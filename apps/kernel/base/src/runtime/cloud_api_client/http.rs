//! Cloud API HTTP transport, URL encoding, and error classification.

#[cfg(test)]
use super::gate::{acquire_cloud_http_slot_blocking_timeout, observe_cloud_http_result};
use super::gate::{
    acquire_cloud_http_slot_with_options, cloud_http_observer_middleware,
    coalesce_key_for_cloud_path, priority_for_cloud_path, run_cloud_ureq_with_429_retry,
    CloudHttpPriority, CloudHttpRequestOptions, CLOUD_HTTP_MAX_429_RETRIES,
    CLOUD_HTTP_MAX_429_RETRY_WAIT,
};
use crate::error::DaemonError;

pub const CLOUD_API_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

pub fn normalize_cloud_api_url(api_url: &str) -> Result<String, DaemonError> {
    let normalized = api_url.trim().trim_end_matches('/').to_string();
    if normalized.is_empty() {
        return Err(DaemonError::LocalTransport {
            operation: "normalize cloud relay api url",
            message: "api_url must not be empty".to_string(),
        });
    }
    Ok(normalized)
}

/// A relay token request must end before the callers' 15 s refresh deadline,
/// so the blocking call never outlives the refresh that started it while giving
/// lossy mobile links enough budget for TCP+TLS handshakes and one retry.
pub const CLOUD_RELAY_TOKEN_REQUEST_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(12);

/// A presence heartbeat may open a fresh TCP+TLS connection or recover from a
/// NAT-blackholed keep-alive socket on mobile LTE, so it needs budget for one retry.
pub const CLOUD_PRESENCE_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(12);

/// Connect budget for Cloud JSON calls (allowing 1-2 TCP SYN retransmits on LTE).
const CLOUD_HTTP_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);
const CLOUD_JSON_RETRY_THRESHOLD: std::time::Duration = std::time::Duration::from_secs(8);
const CLOUD_JSON_RETRY_MIN_REMAINING: std::time::Duration = std::time::Duration::from_secs(2);
const CLOUD_JSON_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

/// General Cloud JSON POST (including non-idempotent control-plane mutations like machine
/// acquisition and ticket consumption): never retries a lost HTTP response behind the caller's
/// back, so callers reconcile uncertain outcomes explicitly.
pub async fn post_cloud_json<T>(
    api_url: String,
    path: &'static str,
    body: serde_json::Value,
) -> Result<T, DaemonError>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    post_cloud_json_async_inner(
        api_url,
        path,
        body,
        CLOUD_API_REQUEST_TIMEOUT,
        false,
        priority_for_cloud_path(path),
        coalesce_key_for_cloud_path(path),
    )
    .await
}

pub async fn post_cloud_json_with_timeout<T>(
    api_url: String,
    path: &'static str,
    body: serde_json::Value,
    timeout: std::time::Duration,
) -> Result<T, DaemonError>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    post_cloud_json_with_priority_and_timeout(
        api_url,
        path,
        body,
        priority_for_cloud_path(path),
        timeout,
    )
    .await
}

pub async fn post_cloud_json_with_priority_and_timeout<T>(
    api_url: String,
    path: &'static str,
    body: serde_json::Value,
    priority: CloudHttpPriority,
    timeout: std::time::Duration,
) -> Result<T, DaemonError>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    post_cloud_json_async_inner(
        api_url,
        path,
        body,
        timeout,
        timeout >= CLOUD_JSON_RETRY_THRESHOLD,
        priority,
        coalesce_key_for_cloud_path(path),
    )
    .await
}

enum BufferedCloudHttpResponse {
    Ok {
        status: u16,
        body: Result<String, String>,
    },
    Status429 {
        retry_after: Option<String>,
        body: String,
        pause: std::time::Duration,
    },
    StatusError {
        status: u16,
        body: String,
    },
    Transport(Box<ureq::Error>),
}

/// Reads the response body and records any HTTP 429 gate pause inside
/// `spawn_blocking` so neither slow HTTP body streams nor persisted `flock`
/// I/O ever block a Tokio worker thread.
fn buffer_ureq_response(
    url: &str,
    result: Result<ureq::Response, Box<ureq::Error>>,
) -> BufferedCloudHttpResponse {
    let record_429 = |retry_after: Option<&str>, body: &str| {
        if retry_after.is_some() {
            super::gate::shared_cloud_http_gate().record_429_pause(url, retry_after)
        } else if let Some(hint) = crate::boundary_helpers::cloud_retry_hint(body) {
            super::gate::shared_cloud_http_gate().record_pause_duration(url, hint);
            hint
        } else {
            super::gate::shared_cloud_http_gate().record_429_pause(url, None)
        }
    };
    match result {
        Ok(response) => {
            let status = response.status();
            if status == 429 {
                let retry_after = response.header("Retry-After").map(str::to_owned);
                let body = response.into_string().unwrap_or_default();
                let pause = record_429(retry_after.as_deref(), &body);
                BufferedCloudHttpResponse::Status429 {
                    retry_after,
                    body,
                    pause,
                }
            } else {
                let body = response.into_string().map_err(|e| e.to_string());
                BufferedCloudHttpResponse::Ok { status, body }
            }
        }
        Err(error) => match *error {
            ureq::Error::Status(429, response) => {
                let retry_after = response.header("Retry-After").map(str::to_owned);
                let body = response.into_string().unwrap_or_default();
                let pause = record_429(retry_after.as_deref(), &body);
                BufferedCloudHttpResponse::Status429 {
                    retry_after,
                    body,
                    pause,
                }
            }
            ureq::Error::Status(status, response) => {
                let body = response.into_string().unwrap_or_default();
                BufferedCloudHttpResponse::StatusError { status, body }
            }
            transport => BufferedCloudHttpResponse::Transport(Box::new(transport)),
        },
    }
}

async fn post_cloud_json_async_inner<T>(
    api_url: String,
    path: &'static str,
    body: serde_json::Value,
    timeout: std::time::Duration,
    retry_allowed: bool,
    priority: CloudHttpPriority,
    coalesce_key: Option<&'static str>,
) -> Result<T, DaemonError>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    let url = format!("{api_url}{path}");
    let serialized = body.to_string();
    let first_timeout = if retry_allowed { timeout / 2 } else { timeout };

    for attempt_429 in 0..=CLOUD_HTTP_MAX_429_RETRIES {
        // Gate waiting has its own deadline so anything refused for waiting too
        // long is rejected before sending, while every admitted send (including
        // after a 429 retry) keeps the full per-request HTTP timeout.
        let wait_deadline = std::time::Instant::now() + timeout;
        let first_slot =
            acquire_cloud_http_slot_with_options(&url, priority, coalesce_key, Some(wait_deadline))
                .await
                .map_err(|error| error.into_daemon_error("post cloud relay json"))?;
        let started = std::time::Instant::now();
        let req_url = url.clone();
        let req_body = serialized.clone();
        let first = tokio::task::spawn_blocking(move || {
            let _slot = first_slot;
            let raw = cloud_json_agent()
                .post(&req_url)
                .timeout(first_timeout)
                .set("content-type", "application/json")
                .send_string(&req_body)
                .map_err(Box::new);
            buffer_ureq_response(&req_url, raw)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "post cloud relay json",
            message: error.to_string(),
        })?;

        let (status, payload) = match first {
            BufferedCloudHttpResponse::Status429 {
                retry_after: retry_after_header,
                body: body_text,
                pause,
            } => {
                if attempt_429 < CLOUD_HTTP_MAX_429_RETRIES
                    && pause <= CLOUD_HTTP_MAX_429_RETRY_WAIT
                    && pause < timeout
                {
                    continue;
                }
                let mut status_err = cloud_status_error(429, body_text);
                if let (Some(secs), DaemonError::LocalTransport { message, .. }) = (
                    retry_after_header
                        .as_deref()
                        .and_then(|v| v.parse::<u64>().ok()),
                    &mut status_err,
                ) {
                    if crate::boundary_helpers::cloud_retry_hint(message).is_none() {
                        *message = format!("{message}; retry in {secs} seconds");
                    }
                }
                return Err(status_err);
            }
            BufferedCloudHttpResponse::StatusError { status, body } => {
                return Err(cloud_status_error(status, body));
            }
            BufferedCloudHttpResponse::Ok { status, body } => (status, body),
            BufferedCloudHttpResponse::Transport(error)
                if retry_allowed && is_retryable_cloud_transport_error(&error) =>
            {
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining < CLOUD_JSON_RETRY_MIN_REMAINING + CLOUD_JSON_RETRY_DELAY {
                    return Err(cloud_transport_error(*error));
                }
                tokio::time::sleep(CLOUD_JSON_RETRY_DELAY).await;
                let retry_wait_budget = timeout
                    .saturating_sub(started.elapsed())
                    .saturating_sub(CLOUD_JSON_RETRY_MIN_REMAINING);
                if retry_wait_budget.is_zero() {
                    return Err(cloud_transport_error(*error));
                }
                let retry_slot = match acquire_cloud_http_slot_with_options(
                    &url,
                    priority,
                    coalesce_key,
                    Some(std::time::Instant::now() + retry_wait_budget),
                )
                .await
                {
                    Ok(slot) => slot,
                    Err(_) => return Err(cloud_transport_error(*error)),
                };
                let retry_budget = remaining.saturating_sub(CLOUD_JSON_RETRY_DELAY);
                let retry_url = url.clone();
                let retry_body = serialized.clone();
                // Use a fresh unpooled agent so a NAT-blackholed keep-alive socket or transient
                // TLS EAGAIN is replaced immediately on retry.
                let retry_result = tokio::task::spawn_blocking(move || {
                    let _slot = retry_slot;
                    let fresh_agent = crate::outbound_dial::agent_builder()
                        .timeout_connect(retry_budget.min(CLOUD_HTTP_CONNECT_TIMEOUT))
                        .redirects(0)
                        .middleware(cloud_http_observer_middleware())
                        .build();
                    let raw = fresh_agent
                        .post(&retry_url)
                        .timeout(retry_budget)
                        .set("content-type", "application/json")
                        .send_string(&retry_body)
                        .map_err(Box::new);
                    buffer_ureq_response(&retry_url, raw)
                })
                .await
                .map_err(|join_error| DaemonError::LocalTransport {
                    operation: "post cloud relay json",
                    message: join_error.to_string(),
                })?;
                match retry_result {
                    BufferedCloudHttpResponse::Ok { status, body } => (status, body),
                    BufferedCloudHttpResponse::Status429 {
                        retry_after: retry_after_header,
                        body: body_text,
                        pause,
                    } => {
                        if attempt_429 < CLOUD_HTTP_MAX_429_RETRIES
                            && pause <= CLOUD_HTTP_MAX_429_RETRY_WAIT
                            && pause < timeout
                        {
                            continue;
                        }
                        let mut status_err = cloud_status_error(429, body_text);
                        if let (Some(secs), DaemonError::LocalTransport { message, .. }) = (
                            retry_after_header
                                .as_deref()
                                .and_then(|v| v.parse::<u64>().ok()),
                            &mut status_err,
                        ) {
                            if crate::boundary_helpers::cloud_retry_hint(message).is_none() {
                                *message = format!("{message}; retry in {secs} seconds");
                            }
                        }
                        return Err(status_err);
                    }
                    BufferedCloudHttpResponse::StatusError { status, body } => {
                        return Err(cloud_status_error(status, body));
                    }
                    BufferedCloudHttpResponse::Transport(err) => {
                        return Err(cloud_transport_error(*err));
                    }
                }
            }
            BufferedCloudHttpResponse::Transport(error) => {
                return Err(cloud_transport_error(*error));
            }
        };

        if !(200..300).contains(&status) {
            return Err(DaemonError::LocalTransport {
                operation: "cloud relay request",
                message: format!(
                    "cloud relay request failed with {status}: POST {} (redirects disabled)",
                    path.split('?').next().unwrap_or_default(),
                ),
            });
        }
        let payload = payload.map_err(|message| DaemonError::LocalTransport {
            operation: "read cloud relay response",
            message,
        })?;
        return serde_json::from_str::<T>(&payload).map_err(|error| DaemonError::LocalTransport {
            operation: "decode cloud relay response",
            message: error.to_string(),
        });
    }
    unreachable!("loop always returns on the final attempt")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudAcknowledgementOutcome {
    Acknowledged,
    Unreachable(String),
}

pub async fn post_cloud_acknowledged_outcome(
    api_url: String,
    path: &'static str,
    body: serde_json::Value,
) -> Result<CloudAcknowledgementOutcome, DaemonError> {
    let url = format!("{api_url}{path}");
    let serialized = body.to_string();
    let req_url = url.clone();
    run_cloud_ureq_with_429_retry(
        &url,
        CloudHttpRequestOptions::for_path(path),
        "acknowledge cloud relay request",
        move || {
            crate::outbound_dial::agent_builder()
                .timeout(CLOUD_API_REQUEST_TIMEOUT)
                .redirects(0)
                .build()
                .post(&req_url)
                .set("content-type", "application/json")
                .send_string(&serialized)
                .map_err(Box::new)
        },
        |result| {
            let response = match result {
                Ok(response) => response,
                Err(error) => match *error {
                    ureq::Error::Status(status, response) => {
                        let body = response.into_string().unwrap_or_default();
                        return Err(cloud_status_error(status, body));
                    }
                    ureq::Error::Transport(error) => {
                        return Ok(CloudAcknowledgementOutcome::Unreachable(error.to_string()));
                    }
                },
            };
            match response.status() {
                200 | 204 => Ok(CloudAcknowledgementOutcome::Acknowledged),
                status => Err(DaemonError::LocalTransport {
                    operation: "acknowledge cloud relay request",
                    message: format!("Cloud did not acknowledge completed logout (HTTP {status})"),
                }),
            }
        },
    )
    .await?
}

pub async fn post_cloud_acknowledged(
    api_url: String,
    path: &'static str,
    body: serde_json::Value,
) -> Result<(), DaemonError> {
    match post_cloud_acknowledged_outcome(api_url, path, body).await? {
        CloudAcknowledgementOutcome::Acknowledged => Ok(()),
        CloudAcknowledgementOutcome::Unreachable(message) => Err(DaemonError::LocalTransport {
            operation: "cloud relay request",
            message,
        }),
    }
}

pub async fn get_cloud_kernel_directory(
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<serde_json::Value, DaemonError> {
    let credential = profile
        .kernel_credential
        .as_deref()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "read My kernels",
            message: "independent kernel enrollment is required".into(),
        })?
        .to_string();
    let url = format!(
        "{}/relay/targets?accountId={}&realmId={}",
        profile.api_url,
        cloud_url_component(&profile.account_id),
        cloud_url_component(&profile.realm_id)
    );
    let req_url = url.clone();
    run_cloud_ureq_with_429_retry(
        &url,
        CloudHttpRequestOptions::with_priority(CloudHttpPriority::Background),
        "read My kernels",
        move || {
            crate::outbound_dial::agent_builder()
                .timeout(CLOUD_API_REQUEST_TIMEOUT)
                .build()
                .get(&req_url)
                .set("x-chariox-kernel-credential", &credential)
                .call()
                .map_err(Box::new)
        },
        |result| {
            let response = result.map_err(|e| cloud_transport_error(*e))?;
            decode_cloud_response(response)
        },
    )
    .await?
}

pub async fn post_cloud_json_authenticated<T>(
    api_url: String,
    path: String,
    bearer_token: String,
    body: serde_json::Value,
) -> Result<T, DaemonError>
where
    T: serde::de::DeserializeOwned + Send + 'static,
{
    let url = format!("{api_url}{path}");
    let serialized = body.to_string();
    let req_url = url.clone();
    run_cloud_ureq_with_429_retry(
        &url,
        CloudHttpRequestOptions::for_path(&path),
        "post authenticated cloud json",
        move || {
            crate::outbound_dial::agent_builder()
                .timeout(CLOUD_API_REQUEST_TIMEOUT)
                .build()
                .post(&req_url)
                .set("authorization", &format!("Bearer {bearer_token}"))
                .set("content-type", "application/json")
                .send_string(&serialized)
                .map_err(Box::new)
        },
        |result| {
            let response = result.map_err(|e| cloud_transport_error(*e))?;
            decode_cloud_response(response)
        },
    )
    .await?
}

/// Streams a Cloud response body into `destination` (via a `.partial` file),
/// refusing bodies larger than `max_bytes`.
#[cfg(test)]
fn post_cloud_acknowledged_outcome_blocking_with_timeout(
    api_url: String,
    path: &str,
    body: serde_json::Value,
    timeout: std::time::Duration,
) -> Result<CloudAcknowledgementOutcome, DaemonError> {
    let url = format!("{api_url}{path}");
    let serialized = body.to_string();
    let result = super::gate::run_cloud_ureq_blocking_with_429_retry(
        &url,
        priority_for_cloud_path(path),
        timeout,
        "acknowledge cloud relay request",
        |io_budget| {
            crate::outbound_dial::agent_builder()
                .timeout(io_budget)
                .redirects(0)
                .build()
                .post(&url)
                .set("content-type", "application/json")
                .send_string(&serialized)
                .map_err(Box::new)
        },
    )?;
    let response = match result {
        Ok(response) => response,
        Err(error) => match *error {
            ureq::Error::Status(status, response) => {
                let body = response.into_string().unwrap_or_default();
                return Err(cloud_status_error(status, body));
            }
            ureq::Error::Transport(error) => {
                return Ok(CloudAcknowledgementOutcome::Unreachable(error.to_string()));
            }
        },
    };
    match response.status() {
        200 | 204 => Ok(CloudAcknowledgementOutcome::Acknowledged),
        status => Err(DaemonError::LocalTransport {
            operation: "acknowledge cloud relay request",
            message: format!("Cloud did not acknowledge completed logout (HTTP {status})"),
        }),
    }
}

#[cfg(test)]
fn post_cloud_acknowledged_blocking_with_timeout(
    api_url: String,
    path: &str,
    body: serde_json::Value,
    timeout: std::time::Duration,
) -> Result<(), DaemonError> {
    match post_cloud_acknowledged_outcome_blocking_with_timeout(api_url, path, body, timeout)? {
        CloudAcknowledgementOutcome::Acknowledged => Ok(()),
        CloudAcknowledgementOutcome::Unreachable(message) => Err(DaemonError::LocalTransport {
            operation: "cloud relay request",
            message,
        }),
    }
}

/// One agent for every Cloud JSON call: its pool keeps the connection a presence refresh opened for
/// the next one, which a kernel with no client otherwise pays a TCP and TLS handshake for every 30 s.
/// Native Cloud calls must not follow browser login redirects.
static CLOUD_JSON_AGENT: std::sync::Mutex<Option<ureq::Agent>> = std::sync::Mutex::new(None);

fn cloud_json_agent() -> ureq::Agent {
    let mut guard = CLOUD_JSON_AGENT
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    guard
        .get_or_insert_with(|| {
            crate::outbound_dial::agent_builder()
                .timeout_connect(CLOUD_HTTP_CONNECT_TIMEOUT)
                .redirects(0)
                .middleware(cloud_http_observer_middleware())
                .build()
        })
        .clone()
}

/// Drops pooled keep-alive Cloud HTTP sockets after a disconnect or network path change so the
/// next Cloud call dials over the active interface instead of waiting for a dead socket to time out.
pub fn reset_cloud_json_agent() {
    let mut guard = CLOUD_JSON_AGENT
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    *guard = None;
}

fn is_retryable_cloud_transport_error(error: &ureq::Error) -> bool {
    let ureq::Error::Transport(transport) = error else {
        return false;
    };
    let kind = transport.kind();
    if matches!(
        kind,
        ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Io
    ) {
        return true;
    }
    let message = transport.to_string().to_ascii_lowercase();
    message.contains("timed out")
        || message.contains("resource temporarily unavailable")
        || message.contains("wouldblock")
        || message.contains("tls connection init failed")
        || message.contains("unexpected eof")
        || message.contains("connection reset")
        || message.contains("broken pipe")
}

#[cfg(test)]
fn post_cloud_json_blocking_with_timeout<T>(
    api_url: String,
    path: &str,
    body: serde_json::Value,
    timeout: std::time::Duration,
) -> Result<T, DaemonError>
where
    T: serde::de::DeserializeOwned,
{
    let retry_allowed = timeout >= CLOUD_JSON_RETRY_THRESHOLD;
    let priority = priority_for_cloud_path(path);
    let url = format!("{api_url}{path}");
    let serialized = body.to_string();
    let first_timeout = if retry_allowed { timeout / 2 } else { timeout };

    for attempt_429 in 0..=CLOUD_HTTP_MAX_429_RETRIES {
        let first_slot = acquire_cloud_http_slot_blocking_timeout(&url, priority, timeout)
            .map_err(|error| error.into_daemon_error("post cloud relay json"))?;
        let started = std::time::Instant::now();
        let first = cloud_json_agent()
            .post(&url)
            .timeout(first_timeout)
            .set("content-type", "application/json")
            .send_string(&serialized);
        drop(first_slot);
        if let Some(pause) = observe_cloud_http_result(&url, &first) {
            if attempt_429 < CLOUD_HTTP_MAX_429_RETRIES
                && pause <= CLOUD_HTTP_MAX_429_RETRY_WAIT
                && timeout > pause + std::time::Duration::from_millis(500)
            {
                continue;
            }
        }
        let response = match first {
            Ok(response) => response,
            Err(error) if retry_allowed && is_retryable_cloud_transport_error(&error) => {
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining < CLOUD_JSON_RETRY_MIN_REMAINING + CLOUD_JSON_RETRY_DELAY {
                    return Err(cloud_transport_error(error));
                }
                std::thread::sleep(CLOUD_JSON_RETRY_DELAY);
                let acquire_budget = timeout
                    .saturating_sub(started.elapsed())
                    .saturating_sub(CLOUD_JSON_RETRY_MIN_REMAINING);
                if acquire_budget.is_zero() {
                    return Err(cloud_transport_error(error));
                }
                let retry_slot = match acquire_cloud_http_slot_blocking_timeout(
                    &url,
                    priority,
                    acquire_budget,
                ) {
                    Ok(slot) => slot,
                    Err(_) => return Err(cloud_transport_error(error)),
                };
                let retry_budget = timeout.saturating_sub(started.elapsed());
                if retry_budget < CLOUD_JSON_RETRY_MIN_REMAINING {
                    retry_slot.cancel_unused();
                    return Err(cloud_transport_error(error));
                }
                let fresh_agent = crate::outbound_dial::agent_builder()
                    .timeout_connect(retry_budget.min(CLOUD_HTTP_CONNECT_TIMEOUT))
                    .redirects(0)
                    .middleware(cloud_http_observer_middleware())
                    .build();
                let retry_result = fresh_agent
                    .post(&url)
                    .timeout(retry_budget)
                    .set("content-type", "application/json")
                    .send_string(&serialized);
                drop(retry_slot);
                if let Some(pause) = observe_cloud_http_result(&url, &retry_result) {
                    if attempt_429 < CLOUD_HTTP_MAX_429_RETRIES
                        && pause <= CLOUD_HTTP_MAX_429_RETRY_WAIT
                        && timeout > pause + std::time::Duration::from_millis(500)
                    {
                        continue;
                    }
                }
                retry_result.map_err(cloud_transport_error)?
            }
            Err(error) => return Err(cloud_transport_error(error)),
        };
        let status = response.status();
        if !(200..300).contains(&status) {
            return Err(DaemonError::LocalTransport {
                operation: "cloud relay request",
                message: format!(
                    "cloud relay request failed with {status}: POST {} (redirects disabled)",
                    path.split('?').next().unwrap_or_default(),
                ),
            });
        }
        let payload = response
            .into_string()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "read cloud relay response",
                message: error.to_string(),
            })?;
        return serde_json::from_str::<T>(&payload).map_err(|error| DaemonError::LocalTransport {
            operation: "decode cloud relay response",
            message: error.to_string(),
        });
    }
    unreachable!("loop always returns on the final attempt")
}

pub async fn post_with_kernel_enrollment(
    profile: &crate::config::PersistedCloudRelayProfile,
    path: &str,
    body: &serde_json::Value,
) -> Result<String, DaemonError> {
    let credential = profile
        .kernel_credential
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "manage linked kernels",
            message: "Enroll this kernel to manage the owner's linked kernels".into(),
        })?
        .to_string();
    let url = format!("{}{path}", profile.api_url);
    let serialized = body.to_string();
    let req_url = url.clone();
    run_cloud_ureq_with_429_retry(
        &url,
        CloudHttpRequestOptions::for_path(path),
        "manage linked kernels",
        move || {
            cloud_json_agent()
                .post(&req_url)
                .timeout(CLOUD_API_REQUEST_TIMEOUT)
                .set("x-chariox-kernel-credential", &credential)
                .set("content-type", "application/json")
                .send_string(&serialized)
                .map_err(Box::new)
        },
        |result| {
            let response = result.map_err(|e| cloud_transport_error(*e))?;
            if !(200..300).contains(&response.status()) {
                return Err(cloud_status_error(response.status(), String::new()));
            }
            response
                .into_string()
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "read cloud relay response",
                    message: error.to_string(),
                })
        },
    )
    .await?
}

pub fn decode_cloud_response<T>(response: ureq::Response) -> Result<T, DaemonError>
where
    T: serde::de::DeserializeOwned,
{
    let payload = response
        .into_string()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "read cloud relay response",
            message: error.to_string(),
        })?;
    serde_json::from_str::<T>(&payload).map_err(|error| DaemonError::LocalTransport {
        operation: "decode cloud relay response",
        message: error.to_string(),
    })
}

pub fn cloud_url_component(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                vec![byte as char]
            }
            _ => format!("%{byte:02X}").chars().collect(),
        })
        .collect()
}

pub fn cloud_transport_error(error: ureq::Error) -> DaemonError {
    let message = match error {
        ureq::Error::Status(status, response) => {
            let retry_after = response
                .header("Retry-After")
                .and_then(|value| value.parse::<u64>().ok());
            let body = response.into_string().unwrap_or_default();
            let mut error = cloud_status_error(status, body);
            if let (429, Some(seconds), DaemonError::LocalTransport { message, .. }) =
                (status, retry_after, &mut error)
            {
                if crate::boundary_helpers::cloud_retry_hint(message).is_none() {
                    message.push_str(&format!(": retry in {seconds} seconds"));
                }
            }
            return error;
        }
        ureq::Error::Transport(error) => error.to_string(),
    };
    DaemonError::LocalTransport {
        operation: "cloud relay request",
        message,
    }
}

pub fn cloud_status_error(status: u16, body: String) -> DaemonError {
    let message = if body.is_empty() {
        format!("cloud relay request failed with {status}")
    } else if let Some(code) = cloud_api_error_code(&body) {
        // Kept before the code, so Cloud's free-text reason can never read as a closed request.
        let closed = if cloud_api_request_closed(&body) {
            CLOSED_REQUEST
        } else {
            ""
        };
        // A client-error denial names its Cloud reason, so a refused grant says which check refused it.
        match cloud_api_error_message(&body).filter(|_| (400..500).contains(&status)) {
            Some(reason) => format!(
                "cloud relay request failed with {status}{closed}: cloud_api_code={code}: {reason}"
            ),
            None => {
                format!("cloud relay request failed with {status}{closed}: cloud_api_code={code}")
            }
        }
    } else {
        format!("cloud relay request failed with {status}")
    };
    DaemonError::LocalTransport {
        operation: "cloud relay request",
        message,
    }
}

pub fn cloud_api_error_code(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|payload| {
            payload
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(|code| code.as_str())
                .map(str::to_string)
        })
}

/// Marks an error whose request Cloud closed: `details.request_id` is `"closed"`.
const CLOSED_REQUEST: &str = " for a closed request";

fn cloud_api_request_closed(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body)
        .is_ok_and(|payload| payload["error"]["details"]["request_id"].as_str() == Some("closed"))
}

/// Cloud's public error text, printable ASCII only and bounded.
pub fn cloud_api_error_message(body: &str) -> Option<String> {
    let payload = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let reason: String = payload
        .get("error")?
        .get("message")?
        .as_str()?
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(120)
        .collect();
    (!reason.trim().is_empty()).then_some(reason)
}

pub fn cloud_error_code(error: &DaemonError) -> Option<&str> {
    let message = match error {
        DaemonError::LocalTransport { message, .. } => message,
        _ => return None,
    };
    let code = message.split_once("cloud_api_code=")?.1;
    Some(code.split(':').next().unwrap_or(code))
}

/// Whether the service said nothing is held under the request: it closed the request, or refused
/// it for stock, budget or an invalid request. Any other failure may have committed the allocation
/// (`acquire_failure` is the one classification), so the request keeps its place.
pub fn cloud_error_is_refusal(error: &DaemonError) -> bool {
    matches!(
        acquire_failure(error),
        AcquireFailure::Closed { .. } | AcquireFailure::Refused { .. }
    )
}

/// The reason Cloud gave with its code, as `cloud_status_error` keeps it for a client error.
pub fn cloud_error_reason(error: &DaemonError) -> Option<&str> {
    let message = match error {
        DaemonError::LocalTransport { message, .. } => message,
        _ => return None,
    };
    let (_, reason) = message.split_once("cloud_api_code=")?.1.split_once(": ")?;
    Some(reason)
}

/// Whether Cloud closed the request this error answers.
fn cloud_request_closed(error: &DaemonError) -> bool {
    let DaemonError::LocalTransport { message, .. } = error else {
        return false;
    };
    message
        .split_once("cloud_api_code=")
        .is_some_and(|(head, _)| head.ends_with(&format!("{CLOSED_REQUEST}: ")))
}

/// What a failed acquire says about the allocation under its request id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcquireFailure {
    /// Cloud refused the request and closed it under the account lock its allocations take: it
    /// holds no allocation under the id and refuses every later try of it, so another request_id
    /// cannot leave two machines.
    Closed { out_of_stock: bool },
    /// Cloud judged this try before it held anything under the id, but did not close it: another
    /// try of the id may still be in flight and commit afterwards, so the refusal says nothing
    /// about the request.
    Refused { out_of_stock: bool },
    /// The allocation may exist: the response was lost or timed out, Cloud failed after it may
    /// have committed, or the error does not say that nothing is held under the id.
    Ambiguous,
}

pub fn acquire_failure(error: &DaemonError) -> AcquireFailure {
    if cloud_request_closed(error) {
        return AcquireFailure::Closed {
            out_of_stock: cloud_error_code(error) == Some("capacity_exceeded"),
        };
    }
    match cloud_error_code(error) {
        Some("capacity_exceeded") => AcquireFailure::Refused { out_of_stock: true },
        Some("budget_exceeded" | "invalid_request") => AcquireFailure::Refused {
            out_of_stock: false,
        },
        _ => AcquireFailure::Ambiguous,
    }
}

pub fn cloud_error_is_retryable(error: &DaemonError) -> bool {
    if let Some(code) = cloud_error_code(error) {
        match code {
            "capacity_exceeded" | "dependency_unavailable" | "internal_error" | "rate_limited" => {
                return true
            }
            "account_deleted"
            | "authorization_denied"
            | "budget_exceeded"
            | "identity_conflict"
            | "identity_revoked"
            | "invalid_request"
            | "not_found"
            | "realm_not_found"
            | "session_invalid"
            | "subscription_required"
            | "user_deleted" => return false,
            _ => {}
        }
    }
    let (operation, message) = match error {
        DaemonError::LocalTransport {
            operation, message, ..
        } => (*operation, message.as_str()),
        _ => return true,
    };
    if operation == "decode cloud relay response" {
        return true;
    }
    ![
        "cloud relay request failed with 400",
        "cloud relay request failed with 401",
        "cloud relay request failed with 402",
        "cloud relay request failed with 403",
        "cloud relay request failed with 404",
        "cloud relay request failed with 409",
        "cloud relay request failed with 410",
        "cloud relay request failed with 422",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

pub fn is_stale_cloud_link_error(error: &DaemonError) -> bool {
    let message = match error {
        DaemonError::LocalTransport { message, .. } => message.as_str(),
        _ => return false,
    };
    [
        "cloud_api_code=session_invalid",
        "cloud_api_code=realm_not_found",
        "cloud_api_code=account_deleted",
        "cloud_api_code=user_deleted",
        "\"code\":\"session_invalid\"",
        "\"code\":\"realm_not_found\"",
        "\"code\":\"account_deleted\"",
        "\"code\":\"user_deleted\"",
        "invalid_session",
        "cloud relay request failed with 401",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_url_component_percent_encodes_query_values() {
        assert_eq!(
            cloud_url_component("token/a+b?x=1"),
            "token%2Fa%2Bb%3Fx%3D1"
        );
        assert_eq!(cloud_url_component("abc-_.~XYZ"), "abc-_.~XYZ");
    }

    #[test]
    fn cloud_api_error_code_reads_cloud_error_payloads() {
        assert_eq!(
            cloud_api_error_code(r#"{"error":{"code":"session_invalid"}}"#),
            Some("session_invalid".to_string())
        );
        assert_eq!(cloud_api_error_code(r#"{"error":{}}"#), None);
    }

    #[test]
    fn cloud_status_error_names_the_client_error_reason_without_changing_the_code() {
        let denied = cloud_status_error(
            403,
            r#"{"error":{"code":"authorization_denied","message":"Kernel target is not fresh and online"}}"#
                .to_string(),
        );
        let DaemonError::LocalTransport { message, .. } = &denied else {
            panic!("transport error")
        };
        assert_eq!(
            message,
            "cloud relay request failed with 403: cloud_api_code=authorization_denied: Kernel target is not fresh and online"
        );
        assert_eq!(cloud_error_code(&denied), Some("authorization_denied"));
        assert!(!cloud_error_is_retryable(&denied));
        // Server errors and control characters never add text.
        let DaemonError::LocalTransport { message, .. } = cloud_status_error(
            500,
            r#"{"error":{"code":"internal_error","message":"database exploded"}}"#.to_string(),
        ) else {
            panic!("transport error")
        };
        assert_eq!(
            message,
            "cloud relay request failed with 500: cloud_api_code=internal_error"
        );
        let DaemonError::LocalTransport { message, .. } = cloud_status_error(
            400,
            "{\"error\":{\"code\":\"invalid_request\",\"message\":\"bad\\u0007\\nvalue\"}}"
                .to_string(),
        ) else {
            panic!("transport error")
        };
        assert_eq!(
            message,
            "cloud relay request failed with 400: cloud_api_code=invalid_request: badvalue"
        );
    }

    #[test]
    fn stale_cloud_link_errors_only_include_invalid_cloud_sessions() {
        assert!(!is_stale_cloud_link_error(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "cloud_api_code=identity_revoked".to_string(),
        }));
        assert!(is_stale_cloud_link_error(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "cloud relay request failed with 401".to_string(),
        }));
        assert!(!is_stale_cloud_link_error(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "network timeout".to_string(),
        }));
        assert!(!is_stale_cloud_link_error(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "cloud relay request failed with 403".to_string(),
        }));
    }

    #[test]
    fn cloud_error_code_preserves_structured_api_failures() {
        let error = DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "cloud relay request failed with 409: cloud_api_code=identity_conflict: body"
                .to_string(),
        };
        assert_eq!(cloud_error_code(&error), Some("identity_conflict"));
        assert_eq!(cloud_error_reason(&error), Some("body"));
        assert_eq!(
            cloud_error_code(&DaemonError::LocalTransport {
                operation: "cloud relay request",
                message: "network timeout".to_string(),
            }),
            None
        );
    }

    #[test]
    fn only_a_refusal_before_commit_is_a_refused_acquire() {
        let failure = |message: &str| {
            acquire_failure(&DaemonError::LocalTransport {
                operation: "cloud relay request",
                message: message.to_string(),
            })
        };
        let coded = |status: u16, code: &str| {
            failure(&format!(
                "cloud relay request failed with {status}: cloud_api_code={code}: body"
            ))
        };
        assert_eq!(
            coded(429, "capacity_exceeded"),
            AcquireFailure::Refused { out_of_stock: true }
        );
        for (status, code) in [(429, "budget_exceeded"), (400, "invalid_request")] {
            assert_eq!(
                coded(status, code),
                AcquireFailure::Refused {
                    out_of_stock: false
                },
                "{code}"
            );
        }
        for (status, code) in [
            (500, "internal_error"),
            (503, "dependency_unavailable"),
            (429, "rate_limited"),
            (503, "admission_denied"),
            (403, "authorization_denied"),
            (409, "identity_conflict"),
            (402, "subscription_required"),
        ] {
            assert_eq!(coded(status, code), AcquireFailure::Ambiguous, "{code}");
        }
        for message in [
            "cloud relay request failed with 502",
            "cloud relay request failed with 400",
            "operation timed out",
            "connection closed before message completed",
        ] {
            assert_eq!(failure(message), AcquireFailure::Ambiguous, "{message}");
        }
        assert_eq!(
            acquire_failure(&DaemonError::MachineRequest {
                code: "invalid_request".into(),
                message: "local".into(),
            }),
            AcquireFailure::Ambiguous
        );
    }

    #[test]
    fn only_cloud_s_closed_detail_closes_an_acquire_request() {
        let refused = |details: serde_json::Value, message: &str| {
            acquire_failure(&cloud_status_error(
                429,
                serde_json::json!({"error":{"code":"capacity_exceeded","message":message,"details":details}})
                    .to_string(),
            ))
        };
        assert_eq!(
            refused(serde_json::json!({"request_id":"closed"}), "sold out"),
            AcquireFailure::Closed { out_of_stock: true }
        );
        assert_eq!(
            acquire_failure(&cloud_status_error(
                400,
                r#"{"error":{"code":"invalid_request","details":{"request_id":"closed"}}}"#.into()
            )),
            AcquireFailure::Closed {
                out_of_stock: false
            }
        );
        // Neither another detail nor Cloud's free-text reason closes the request.
        for (details, message) in [
            (serde_json::json!({"request_id":"open"}), "sold out"),
            (
                serde_json::json!({}),
                "x for a closed request: cloud_api_code=capacity_exceeded: y",
            ),
        ] {
            assert_eq!(
                refused(details, message),
                AcquireFailure::Refused { out_of_stock: true },
                "{message}"
            );
        }
    }

    #[test]
    fn cloud_error_retryability_preserves_terminal_and_transient_classes() {
        assert!(!cloud_error_is_retryable(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "cloud relay request failed with 409: cloud_api_code=identity_conflict: body"
                .to_string(),
        }));
        assert!(cloud_error_is_retryable(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message:
                "cloud relay request failed with 503: cloud_api_code=dependency_unavailable: body"
                    .to_string(),
        }));
        assert!(cloud_error_is_retryable(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message:
                "cloud relay request failed with 503: cloud_api_code=service_unavailable: body"
                    .to_string(),
        }));
        assert!(cloud_error_is_retryable(&DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: "network timeout".to_string(),
        }));
        assert!(cloud_error_is_retryable(&DaemonError::LocalTransport {
            operation: "decode cloud relay response",
            message: "unexpected response shape".to_string(),
        }));
    }

    fn read_fixture_request(stream: &mut std::net::TcpStream) {
        use std::io::{BufRead, BufReader, Read};

        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .expect("bound fixture request read");
        let mut reader = BufReader::new(stream);
        let mut content_length = 0;
        let mut line = String::new();
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).expect("read request headers") > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().expect("request body length");
                }
            }
        }
        let mut body = vec![0; content_length];
        reader
            .read_exact(&mut body)
            .expect("read complete request body");
    }

    fn acknowledgement_fixture(status: u16, body: &str) -> Result<(), DaemonError> {
        use std::io::Write;
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind Cloud acknowledgement fixture");
        let address = listener.local_addr().expect("Cloud fixture address");
        let response = format!(
            "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept Cloud request");
            read_fixture_request(&mut stream);
            stream
                .write_all(response.as_bytes())
                .expect("send Cloud acknowledgement fixture");
        });
        let result = post_cloud_acknowledged_blocking_with_timeout(
            format!("http://{address}"),
            "/auth/logout",
            serde_json::json!({}),
            std::time::Duration::from_secs(1),
        );
        fixture.join().expect("Cloud acknowledgement fixture");
        result
    }

    #[test]
    fn cloud_acknowledgement_accepts_an_empty_completed_204_response() {
        let result = acknowledgement_fixture(204, "");
        assert!(
            result.is_ok(),
            "HTTP 204 must acknowledge completed revocation: {result:?}"
        );
    }

    #[test]
    fn cloud_acknowledgement_accepts_completed_200_without_requiring_json() {
        assert!(acknowledgement_fixture(200, "completed").is_ok());
    }

    #[test]
    fn cloud_acknowledgement_outcome_distinguishes_unreachable_cloud_from_http_rejection() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral closed port");
        let closed_address = listener.local_addr().expect("closed port address");
        drop(listener);
        let unreachable = post_cloud_acknowledged_outcome_blocking_with_timeout(
            format!("https://{closed_address}"),
            "/kernels/unlink",
            serde_json::json!({}),
            std::time::Duration::from_secs(1),
        )
        .expect("transport failure must classify as unreachable, not rejection");
        assert!(
            matches!(unreachable, CloudAcknowledgementOutcome::Unreachable(ref reason) if !reason.is_empty()),
            "expected Unreachable outcome, got {unreachable:?}"
        );

        let rejected = acknowledgement_fixture(503, r#"{"code":"dependency_unavailable"}"#);
        assert!(rejected.is_err(), "HTTP 503 must remain an explicit error");
    }

    #[test]
    fn cloud_acknowledgement_rejects_pending_redirect_and_failed_responses() {
        for status in [201, 202, 301, 302, 307, 308, 400, 401, 403, 409, 500] {
            assert!(
                acknowledgement_fixture(status, "").is_err(),
                "HTTP {status} is not completed acknowledgement"
            );
        }
        let error = acknowledgement_fixture(401, r#"{"error":{"code":"session_invalid"}}"#)
            .expect_err("Cloud failure must remain an error");
        assert_eq!(cloud_error_code(&error), Some("session_invalid"));
    }

    #[test]
    fn cloud_acknowledgement_does_not_follow_a_redirect_to_success() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind redirect fixture");
        let address = listener.local_addr().expect("redirect fixture address");
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept original logout");
            read_fixture_request(&mut stream);
            let response = format!("HTTP/1.1 302 Found\r\nLocation: http://{address}/redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            stream
                .write_all(response.as_bytes())
                .expect("send redirect");
            drop(stream);
            listener
                .set_nonblocking(true)
                .expect("poll redirect listener");
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            while std::time::Instant::now() < deadline {
                if let Ok((mut followed, _)) = listener.accept() {
                    read_fixture_request(&mut followed);
                    followed
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .expect("send redirected success");
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            false
        });
        let result = post_cloud_acknowledged_blocking_with_timeout(
            format!("http://{address}"),
            "/auth/logout",
            serde_json::json!({}),
            std::time::Duration::from_secs(1),
        );
        assert!(result.is_err());
        assert!(
            !fixture.join().expect("redirect fixture"),
            "logout must not follow redirects"
        );
    }

    #[test]
    fn cloud_post_has_a_total_response_deadline() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stalled Cloud fixture");
        let address = listener
            .local_addr()
            .expect("stalled Cloud fixture address");
        let fixture = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().expect("accept stalled Cloud request");
            std::thread::sleep(std::time::Duration::from_millis(250));
        });
        let started = std::time::Instant::now();
        let result = post_cloud_json_blocking_with_timeout::<serde_json::Value>(
            format!("http://{address}"),
            "/stalled",
            serde_json::json!({}),
            std::time::Duration::from_millis(50),
        );
        assert!(result.is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        fixture.join().expect("stalled Cloud fixture");
    }

    #[tokio::test]
    async fn cloud_json_post_reports_migration_redirect_without_following_it() {
        for status in [301, 302, 303, 307, 308] {
            assert_cloud_post_redirect(status).await;
        }
    }

    async fn assert_cloud_post_redirect(status: u16) {
        use std::io::Write;

        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind migration redirect fixture");
        let address = listener.local_addr().expect("migration fixture address");
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept migration request");
            read_fixture_request(&mut stream);
            write!(stream, "HTTP/1.1 {status} Found\r\nLocation: http://{address}/access-login?secret=synthetic-location-sentinel\r\nContent-Type: text/html\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .expect("send Access redirect");
            drop(stream);
            listener.set_nonblocking(true).expect("poll login listener");
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            while std::time::Instant::now() < deadline {
                if let Ok((mut followed, _)) = listener.accept() {
                    read_fixture_request(&mut followed);
                    let body = "<html>synthetic-login-body-sentinel</html>";
                    write!(followed, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                        .expect("send Access login page");
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            false
        });
        let result = post_cloud_json::<serde_json::Value>(
            format!("http://{address}"),
            "/auth/kernel/migrate",
            serde_json::json!({"machineCredential": "synthetic-request-sentinel"}),
        )
        .await;
        let followed = fixture.join().expect("migration redirect fixture");
        let error = result.expect_err("migration redirect must remain a request failure");
        assert!(matches!(
            error,
            DaemonError::LocalTransport {
                operation: "cloud relay request",
                ..
            }
        ));
        let message = error.to_string();
        assert!(
            message.contains(&status.to_string()),
            "report the original HTTP status"
        );
        assert!(
            message.contains("/auth/kernel/migrate"),
            "identify the failing Cloud call"
        );
        assert!(
            !message.contains("sentinel"),
            "do not expose request, Location or response material"
        );
        assert!(
            cloud_error_is_retryable(&error),
            "policy repairs must allow retry"
        );
        assert!(
            !is_stale_cloud_link_error(&error),
            "a redirect must not clear the profile"
        );
        assert!(
            !followed,
            "credential-bearing Cloud POST must not follow redirects"
        );
    }

    #[tokio::test]
    async fn cloud_json_post_preserves_created_runtime_token_response() {
        use std::io::Write;

        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind runtime token fixture");
        let address = listener
            .local_addr()
            .expect("runtime token fixture address");
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept runtime token request");
            read_fixture_request(&mut stream);
            let body = r#"{"token":"synthetic-runtime-token","tokenId":"synthetic-token-id","expiresAt":"2026-10-12T20:20:00.000Z"}"#;
            write!(stream, "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .expect("send created runtime token");
        });
        let result =
            post_cloud_json::<crate::runtime::cloud_api_client::CloudRuntimeTokenResponse>(
                format!("http://{address}"),
                "/relay/token",
                serde_json::json!({"kernelCredential": "synthetic-kernel-credential"}),
            )
            .await;
        fixture.join().expect("runtime token fixture");
        let issued = result.expect("JSON 201 remains the runtime token contract");
        assert_eq!(issued.token, "synthetic-runtime-token");
        assert_eq!(issued.expires_at, "2026-10-12T20:20:00.000Z");
    }

    #[tokio::test]
    async fn cloud_json_post_retries_once_on_fresh_connection_after_transient_transport_drop() {
        use std::io::Write;

        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind transient drop fixture");
        let address = listener.local_addr().expect("transient drop address");
        let fixture = std::thread::spawn(move || {
            // Attempt 1: accept and drop immediately without writing a status line (models
            // a NAT-blackholed keep-alive socket or transient TLS/socket drop on LTE).
            let (mut first, _) = listener.accept().expect("accept first attempt");
            read_fixture_request(&mut first);
            drop(first);

            // Attempt 2: fresh connection succeeds cleanly.
            let (mut second, _) = listener.accept().expect("accept retry attempt");
            read_fixture_request(&mut second);
            let body = r#"{"token":"synthetic-retried-token","tokenId":"synthetic-id","expiresAt":"2026-10-12T20:20:00.000Z"}"#;
            write!(
                second,
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("send retried runtime token");
        });

        let result = post_cloud_json_with_timeout::<
            crate::runtime::cloud_api_client::CloudRuntimeTokenResponse,
        >(
            format!("http://{address}"),
            "/relay/token",
            serde_json::json!({"kernelCredential": "synthetic-kernel-credential"}),
            CLOUD_RELAY_TOKEN_REQUEST_TIMEOUT,
        )
        .await;
        fixture.join().expect("transient drop fixture");
        let issued = result.expect("transient transport drop must recover on fresh retry");
        assert_eq!(issued.token, "synthetic-retried-token");
    }

    #[test]
    fn cloud_json_agent_reset_drops_stale_keep_alive_socket_so_next_post_dials_fresh() {
        use std::io::Write;
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc,
        };

        reset_cloud_json_agent();
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind keep-alive Cloud fixture");
        let address = listener.local_addr().expect("keep-alive fixture address");
        let stale_reuses = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let stale_reuses_srv = Arc::clone(&stale_reuses);
        let stop_srv = Arc::clone(&stop);

        // Connection 1 answers once with keep-alive, then silently stalls any reuse (simulating a
        // dead half-open TCP socket bound to the old Wi-Fi/LTE interface). Connection 2 answers
        // immediately, representing a fresh dial on the new interface.
        let server = std::thread::spawn(move || {
            let (mut first, _) = listener.accept().expect("accept first keep-alive socket");
            read_fixture_request(&mut first);
            let ok = r#"{"ok":true}"#;
            write!(
                first,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{ok}",
                ok.len()
            )
            .expect("send keep-alive reply");
            let first_watcher = std::thread::spawn(move || {
                let _ = first.set_read_timeout(Some(std::time::Duration::from_millis(50)));
                let mut byte = [0_u8; 1];
                while !stop_srv.load(Ordering::SeqCst) {
                    match std::io::Read::read(&mut first, &mut byte) {
                        Ok(0) => break,
                        Ok(_) => {
                            stale_reuses_srv.fetch_add(1, Ordering::SeqCst);
                            while !stop_srv.load(Ordering::SeqCst) {
                                std::thread::sleep(std::time::Duration::from_millis(20));
                            }
                            break;
                        }
                        Err(err)
                            if matches!(
                                err.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        Err(_) => break,
                    }
                }
            });

            listener.set_nonblocking(true).expect("poll second socket");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let mut accepted_second = false;
            while std::time::Instant::now() < deadline {
                if let Ok((mut second, _)) = listener.accept() {
                    let _ = second.set_nonblocking(false);
                    read_fixture_request(&mut second);
                    write!(
                        second,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ok}",
                        ok.len()
                    )
                    .expect("send fresh-connection reply");
                    accepted_second = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            stop.store(true, Ordering::SeqCst);
            first_watcher.join().expect("first socket watcher");
            accepted_second
        });

        let base = format!("http://{address}");
        let first = post_cloud_json_blocking_with_timeout::<serde_json::Value>(
            base.clone(),
            "/kernels/presence",
            serde_json::json!({"online": true}),
            std::time::Duration::from_secs(2),
        );
        assert!(first.is_ok(), "initial presence should succeed: {first:?}");

        reset_cloud_json_agent();

        let started = std::time::Instant::now();
        let second = post_cloud_json_blocking_with_timeout::<serde_json::Value>(
            base,
            "/kernels/presence",
            serde_json::json!({"online": true}),
            std::time::Duration::from_secs(2),
        );
        let elapsed = started.elapsed();
        let accepted_second = server.join().expect("keep-alive fixture");
        reset_cloud_json_agent();

        assert!(
            second.is_ok(),
            "post-reset presence must dial fresh and succeed: {second:?}"
        );
        assert!(accepted_second, "post-reset call must open a fresh socket");
        assert_eq!(
            stale_reuses.load(Ordering::SeqCst),
            0,
            "stale keep-alive socket must not be reused after reset"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "fresh dial should finish promptly, took {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn row2606_shared_429_pause_and_reserved_reconnect_budget_across_callers() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        // 1. Shared 429 Retry-After pause + transparent wait-and-retry:
        //    When Cloud answers 429 Retry-After: 2, BOTH the original caller (which retries
        //    automatically instead of failing with an error) AND any concurrent caller on
        //    another path wait out the full shared 2s pause and succeed cleanly.
        let pause_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let pause_addr = pause_listener.local_addr().unwrap();
        let pause_hits = Arc::new(AtomicUsize::new(0));
        let pause_stop = Arc::new(AtomicBool::new(false));
        let server_hits = Arc::clone(&pause_hits);
        let server_stop = Arc::clone(&pause_stop);
        let pause_server = std::thread::spawn(move || {
            pause_listener.set_nonblocking(true).unwrap();
            let mut first_hit: Option<Instant> = None;
            let mut subsequent_delays: Vec<Duration> = Vec::new();
            while !server_stop.load(Ordering::SeqCst) {
                match pause_listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        read_fixture_request(&mut stream);
                        let n = server_hits.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            first_hit = Some(Instant::now());
                            let _ = stream.write_all(
                                b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 2\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                            );
                        } else {
                            if let Some(t0) = first_hit {
                                subsequent_delays.push(t0.elapsed());
                            }
                            let _ = stream.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                            );
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            subsequent_delays
        });

        let pause_base = format!("http://{pause_addr}");
        let first_base = pause_base.clone();
        let first_task = tokio::spawn(async move {
            post_cloud_json::<serde_json::Value>(
                first_base,
                "/control-plane",
                serde_json::json!({"action": "capabilities"}),
            )
            .await
        });
        // Wait until hit #1 (429) has been observed, then fire a second independent caller.
        while pause_hits.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        let second_task = tokio::spawn(async move {
            post_cloud_json::<serde_json::Value>(
                pause_base,
                "/relay/targets",
                serde_json::json!({"accountId": "a"}),
            )
            .await
        });

        let first = first_task
            .await
            .unwrap()
            .expect("first caller must wait out 429 Retry-After: 2 and retry to success");
        let second = second_task
            .await
            .unwrap()
            .expect("second caller must also wait out shared 429 pause and succeed");
        assert_eq!(first["ok"], true);
        assert_eq!(second["ok"], true);
        pause_stop.store(true, Ordering::SeqCst);
        let delays = pause_server.join().unwrap();
        assert_eq!(delays.len(), 2, "expected retry + second caller after 429");
        for (idx, delay) in delays.iter().enumerate() {
            assert!(
                *delay >= Duration::from_millis(1800),
                "post-429 hit #{idx} arrived after only {delay:?} instead of respecting 2s Retry-After"
            );
        }

        // 2. Per-minute budget (100/min with 10 reserved strictly for the person's own actions):
        //    90 background requests fill the general budget; excess periodic /kernels/presence
        //    and default /relay/token requests MUST wait (never spending the 10 reserved slots),
        //    while explicit person actions (/kernels/unlink, /kernels/rebind-machine,
        //    /auth/device/start, explicit Immediate /relay/token) proceed at once.
        let limit_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let limit_addr = limit_listener.local_addr().unwrap();
        let bg_hits = Arc::new(AtomicUsize::new(0));
        let imm_hits = Arc::new(AtomicUsize::new(0));
        let limit_stop = Arc::new(AtomicBool::new(false));
        let s_bg = Arc::clone(&bg_hits);
        let s_imm = Arc::clone(&imm_hits);
        let s_stop = Arc::clone(&limit_stop);
        let limit_server = std::thread::spawn(move || {
            limit_listener.set_nonblocking(true).unwrap();
            while !s_stop.load(Ordering::SeqCst) {
                match limit_listener.accept() {
                    Ok((mut stream, _)) => {
                        use std::io::{BufRead, BufReader, Read};
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                        let mut reader = BufReader::new(&mut stream);
                        let mut req_line = String::new();
                        let _ = reader.read_line(&mut req_line);
                        let mut content_length = 0usize;
                        let mut header = String::new();
                        loop {
                            header.clear();
                            if reader.read_line(&mut header).unwrap_or(0) == 0
                                || header == "\r\n"
                                || header == "\n"
                            {
                                break;
                            }
                            if let Some((name, val)) = header.split_once(':') {
                                if name.eq_ignore_ascii_case("content-length") {
                                    content_length = val.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                        if content_length > 0 {
                            let mut body = vec![0u8; content_length];
                            let _ = reader.read_exact(&mut body);
                        }
                        if req_line.starts_with("POST /kernels/unlink ")
                            || req_line.starts_with("POST /kernels/rebind-machine ")
                            || req_line.starts_with("POST /auth/device/start ")
                        {
                            s_imm.fetch_add(1, Ordering::SeqCst);
                        } else {
                            s_bg.fetch_add(1, Ordering::SeqCst);
                        }
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        let limit_base = format!("http://{limit_addr}");
        let mut initial = Vec::new();
        for i in 0..90 {
            let base = limit_base.clone();
            initial.push(tokio::spawn(async move {
                post_cloud_json::<serde_json::Value>(
                    base,
                    "/control-plane",
                    serde_json::json!({"seq": i}),
                )
                .await
            }));
        }
        for handle in initial {
            handle.await.unwrap().expect("initial 90 background ok");
        }
        assert_eq!(bg_hits.load(Ordering::SeqCst), 90);

        // Periodic /kernels/presence and default /relay/token renewals must NOT touch
        // the 10 reserved person-action slots once the 90/min general budget is full.
        let mut excess = Vec::new();
        for path in [
            "/kernels/presence",
            "/relay/token",
            "/auth/device/poll",
            "/control-plane",
        ] {
            let base = limit_base.clone();
            excess.push(tokio::spawn(async move {
                post_cloud_json::<serde_json::Value>(base, path, serde_json::json!({})).await
            }));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            bg_hits.load(Ordering::SeqCst),
            90,
            "periodic presence/poll/renewal must wait once the 90/min general budget is full"
        );

        // Meanwhile, 10 explicit person actions proceed immediately via the 10 reserved slots.
        let imm_started = Instant::now();
        let person_paths = [
            "/kernels/unlink",
            "/kernels/rebind-machine",
            "/auth/device/start",
        ];
        for i in 0..10 {
            let path = person_paths[i % person_paths.len()];
            let res = post_cloud_json_with_timeout::<serde_json::Value>(
                limit_base.clone(),
                path,
                serde_json::json!({"i": i}),
                Duration::from_secs(5),
            )
            .await;
            assert!(
                res.is_ok(),
                "reserved person action {i} ({path}) failed: {res:?}"
            );
        }
        assert_eq!(imm_hits.load(Ordering::SeqCst), 10);
        assert!(
            imm_started.elapsed() < Duration::from_secs(3),
            "reserved person actions must not wait behind queued background requests"
        );
        assert_eq!(
            bg_hits.load(Ordering::SeqCst),
            90,
            "queued background/periodic requests must remain held while window is full"
        );

        for handle in excess {
            handle.abort();
        }
        limit_stop.store(true, Ordering::SeqCst);
        limit_server.join().unwrap();
    }

    #[tokio::test]
    async fn row2606_wait_limit_separate_from_http_timeout_and_refuses_before_sending() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::Duration;

        let spawn_delayed_ok_server = |answer_delay: Duration, body: &'static str| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let s_hits = Arc::clone(&hits);
            let s_stop = Arc::clone(&stop);
            let handle = std::thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                while !s_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            read_fixture_request(&mut stream);
                            s_hits.fetch_add(1, Ordering::SeqCst);
                            if !answer_delay.is_zero() {
                                std::thread::sleep(answer_delay);
                            }
                            let reply = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(reply.as_bytes());
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            (format!("http://{addr}"), hits, stop, handle)
        };

        // 1. Refused for waiting too long -> rejected BEFORE sending (0 server hits).
        {
            let (base, hits, stop, server) =
                spawn_delayed_ok_server(Duration::ZERO, r#"{"ok":true}"#);
            super::super::gate::shared_cloud_http_gate()
                .record_pause_duration(&base, Duration::from_secs(3));
            let err = post_cloud_json_with_timeout::<serde_json::Value>(
                base,
                "/auth/kernel/migrate",
                serde_json::json!({}),
                Duration::from_millis(400),
            )
            .await
            .expect_err("request whose wait exceeds the gate wait limit must fail");
            assert!(
                err.to_string().contains("timed out waiting"),
                "expected gate wait timeout error, got: {err}"
            );
            assert_eq!(
                hits.load(Ordering::SeqCst),
                0,
                "request refused for waiting too long must never be sent"
            );
            stop.store(true, Ordering::SeqCst);
            server.join().unwrap();
        }

        // 2. Admitted just before the wait limit -> gets the full HTTP timeout (2 s answer succeeds).
        {
            let (base, hits, stop, server) =
                spawn_delayed_ok_server(Duration::from_secs(2), r#"{"admitted":true}"#);
            super::super::gate::shared_cloud_http_gate()
                .record_pause_duration(&base, Duration::from_millis(2600));
            let value = post_cloud_json_with_timeout::<serde_json::Value>(
                base,
                "/control-plane",
                serde_json::json!({}),
                Duration::from_secs(3),
            )
            .await
            .expect("request admitted just before the 3 s wait limit must keep full 3 s HTTP timeout for 2 s server answer");
            assert_eq!(value["admitted"], true);
            assert_eq!(hits.load(Ordering::SeqCst), 1);
            stop.store(true, Ordering::SeqCst);
            server.join().unwrap();
        }

        // 3. Same after a 429 retry: admitted just before wait limit -> 429 Retry-After: 2 ->
        //    second send keeps full HTTP timeout and succeeds on a 2 s server answer.
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let s_hits = Arc::clone(&hits);
            let s_stop = Arc::clone(&stop);
            let server = std::thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                while !s_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            read_fixture_request(&mut stream);
                            let n = s_hits.fetch_add(1, Ordering::SeqCst);
                            if n == 0 {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 2\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                                );
                            } else {
                                std::thread::sleep(Duration::from_secs(2));
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"retried\":true}",
                                );
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            let base = format!("http://{addr}");
            super::super::gate::shared_cloud_http_gate()
                .record_pause_duration(&base, Duration::from_millis(2600));
            let value = post_cloud_json_with_timeout::<serde_json::Value>(
                base,
                "/control-plane",
                serde_json::json!({}),
                Duration::from_secs(3),
            )
            .await
            .expect(
                "second send after 429 retry must keep full 3 s HTTP timeout for 2 s server answer",
            );
            assert_eq!(value["retried"], true);
            assert_eq!(hits.load(Ordering::SeqCst), 2);
            stop.store(true, Ordering::SeqCst);
            server.join().unwrap();
        }

        // 4. Blocking helper keeps full per-request timeout after near-limit gate wait.
        {
            let (base, hits, stop, server) =
                spawn_delayed_ok_server(Duration::from_secs(2), r#"{"blocking":true}"#);
            super::super::gate::shared_cloud_http_gate()
                .record_pause_duration(&base, Duration::from_millis(2600));
            let observed_io_budget = Arc::new(std::sync::Mutex::new(None));
            let captured = Arc::clone(&observed_io_budget);
            let url = format!("{base}/v1/kernels/bootstrap/exchange");
            let response = tokio::task::spawn_blocking(move || {
                super::super::gate::run_cloud_ureq_blocking_with_429_retry(
                    &url,
                    CloudHttpPriority::Immediate,
                    Duration::from_secs(3),
                    "blocking test",
                    |io_budget| {
                        *captured.lock().unwrap() = Some(io_budget);
                        crate::outbound_dial::agent_builder()
                            .timeout(io_budget)
                            .redirects(0)
                            .build()
                            .post(&url)
                            .set("content-type", "application/json")
                            .send_string("{}")
                            .map_err(Box::new)
                    },
                )
            })
            .await
            .unwrap()
            .expect("blocking gate call must succeed")
            .expect("2 s server answer must succeed with full 3 s HTTP timeout");
            assert_eq!(response.status(), 200);
            assert_eq!(
                *observed_io_budget.lock().unwrap(),
                Some(Duration::from_secs(3)),
                "blocking helper must pass full per-request timeout after gate admission"
            );
            assert_eq!(hits.load(Ordering::SeqCst), 1);
            stop.store(true, Ordering::SeqCst);
            server.join().unwrap();
        }

        // 5. All 3 key-carrying POSTs (/auth/kernel/migrate, /v1/kernels/context/ticket,
        //    /clients/pair) via real post_cloud_json (20 s timeout) admitted just before the
        //    20 s wait limit keep the full 20 s HTTP timeout and succeed on a 2 s server answer.
        {
            let (migrate_base, migrate_hits, migrate_stop, migrate_server) =
                spawn_delayed_ok_server(
                    Duration::from_secs(2),
                    r#"{"kernelCredential":"migrated-grant"}"#,
                );
            let (ticket_base, ticket_hits, ticket_stop, ticket_server) = spawn_delayed_ok_server(
                Duration::from_secs(2),
                r#"{"kind":"owner_managed_machine"}"#,
            );
            let (pair_base, pair_hits, pair_stop, pair_server) =
                spawn_delayed_ok_server(Duration::from_secs(2), r#"{"paired":true}"#);

            let gate = super::super::gate::shared_cloud_http_gate();
            gate.record_pause_duration(&migrate_base, Duration::from_millis(19_400));
            gate.record_pause_duration(&ticket_base, Duration::from_millis(19_400));
            gate.record_pause_duration(&pair_base, Duration::from_millis(19_400));

            let (migrate_res, ticket_res, pair_res) = tokio::join!(
                post_cloud_json::<serde_json::Value>(
                    migrate_base,
                    "/auth/kernel/migrate",
                    serde_json::json!({"machineCredential": "mc-test"}),
                ),
                post_cloud_json::<serde_json::Value>(
                    ticket_base,
                    crate::managed_context::owner_authority::TICKET_ENDPOINT,
                    serde_json::json!({"kernelCredential": "kc-test"}),
                ),
                post_cloud_json::<serde_json::Value>(
                    pair_base,
                    "/clients/pair",
                    serde_json::json!({"token": "pair-test"}),
                ),
            );

            let migrate_val = migrate_res.expect(
                "/auth/kernel/migrate must keep full 20 s HTTP timeout after near-limit gate wait",
            );
            let ticket_val = ticket_res
                .expect("owner ticket consumption must keep full 20 s HTTP timeout after near-limit gate wait");
            let pair_val = pair_res.expect(
                "/clients/pair must keep full 20 s HTTP timeout after near-limit gate wait",
            );

            assert_eq!(migrate_val["kernelCredential"], "migrated-grant");
            assert_eq!(ticket_val["kind"], "owner_managed_machine");
            assert_eq!(pair_val["paired"], true);
            assert_eq!(migrate_hits.load(Ordering::SeqCst), 1);
            assert_eq!(ticket_hits.load(Ordering::SeqCst), 1);
            assert_eq!(pair_hits.load(Ordering::SeqCst), 1);

            migrate_stop.store(true, Ordering::SeqCst);
            ticket_stop.store(true, Ordering::SeqCst);
            pair_stop.store(true, Ordering::SeqCst);
            migrate_server.join().unwrap();
            ticket_server.join().unwrap();
            pair_server.join().unwrap();
        }
    }
}
