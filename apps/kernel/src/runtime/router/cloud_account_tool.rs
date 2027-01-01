// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2207: on-demand `chariox.cloud_account` agent tool for checking,
//! connecting, cancelling sign-in, or signing out this machine's Chariox Cloud
//! account without a confirmation card. The sign-in approval at the Cloud page
//! stays with the person.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::watch;

use super::CommandRouter;
use crate::boundary_helpers::paired_cloud_origin;
use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
use crate::error::DaemonError;
use crate::local::{
    CloudRelayLoginPollStatus, CloudRelayLoginStart, ConnectCloudRelayRequest, LocalDaemonRequest,
    LocalDaemonResponse, LogoutCloudRelayRequest, PollCloudRelayLoginRequest,
    StartCloudRelayLoginRequest,
};
use crate::runtime::cloud_relay_connection_executor::execute_connect_cloud_relay_request;
use crate::runtime::cloud_relay_control::active_cloud_profile;
use crate::runtime::cloud_relay_login_executor::execute_poll_cloud_relay_login_request;
use crate::runtime::self_host_terminal_grants;
use crate::runtime::state::cloud_sign_in_gate::cloud_sign_in_refusal;
use crate::transport::runtime_tools::cloud_account::{parse_action, CloudAccountAction};
use crate::transport::runtime_tools::RuntimeToolResult;

fn tool_error(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

fn now_epoch_ms() -> i64 {
    i64::try_from(crate::session::unix_epoch_ms()).unwrap_or(i64::MAX)
}

fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

/// Only a linked profile (not permanently removed in Cloud) counts as signed in.
fn signed_in_profile(config: &DaemonConfig) -> Option<&PersistedCloudRelayProfile> {
    active_cloud_profile(config).filter(|profile| !profile.kernel_unlinked)
}

fn removed_in_cloud_profile(config: &DaemonConfig) -> Option<&PersistedCloudRelayProfile> {
    config
        .cloud_relay
        .as_ref()
        .filter(|profile| profile.kernel_unlinked)
}

fn configured_cloud_origin(config: &DaemonConfig) -> Option<String> {
    match config.cloud_relay.as_ref() {
        Some(profile) => {
            paired_cloud_origin(&profile.api_url).or_else(|| config.cloud_sign_in_origin.clone())
        }
        None if self_host_terminal_grants::required(config) => None,
        None => config.cloud_sign_in_origin.clone(),
    }
}

impl CommandRouter {
    async fn live_relay_connected(&self, config: &DaemonConfig) -> bool {
        let state = self.relay_state.read().await;
        state.connected()
            && config.relay_url.is_some()
            && state.connected_relay_url() == config.relay_url
    }

    pub(super) async fn dispatch_cloud_account_tool(
        &self,
        auth_token: &str,
        arguments: Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        if self
            .runtime_state
            .token_belongs_to_a_visitors_agent(auth_token)
        {
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tools.call",
                message: "an agent that answers a visitor has no tools of this computer".into(),
            });
        }
        let run = self.runtime_mcp_catalog_run(auth_token).ok_or_else(|| {
            tool_error(
                "cloud_account_owner_only",
                "Only a running agent of this machine's owner can manage its Cloud account.",
            )
        })?;
        let reach = self
            .runtime_state
            .reach_caller_for_run(run.id())
            .map_err(|_| {
                tool_error(
                    "cloud_account_owner_only",
                    "Only a running agent of this machine's owner can manage its Cloud account.",
                )
            })?;
        if let Some(agent_id) = run.agent_instance_id() {
            self.runtime_state
                .refuse_during_completion_check(run.session_id(), agent_id)?;
        }
        self.runtime_state
            .clear_satisfied_runtime_catalog_continuation_for_tool(
                auth_token,
                crate::transport::runtime_tools::cloud_account::NAME,
            );
        let action = parse_action(arguments)?;
        if !matches!(action, CloudAccountAction::Status) {
            self.runtime_state
                .require_owners_consent_of_agent(&reach.agent_id)
                .map_err(cloud_sign_in_refusal)?;
        }
        let sign_in_state = self.runtime_state.cloud_account_sign_in().clone();

        match action {
            CloudAccountAction::Status => {
                let config = self.config_projection.snapshot();
                if let Some(profile) = signed_in_profile(&config) {
                    let connected = self.live_relay_connected(&config).await;
                    return Ok(RuntimeToolResult {
                        ok: true,
                        payload: json!({
                            "status": "signed_in",
                            "email": profile.email,
                            "api_url": profile.api_url,
                            "connected": connected,
                        }),
                    });
                }
                if let Some(pending) = sign_in_state.active_pending(now_epoch_ms()) {
                    return Ok(RuntimeToolResult {
                        ok: true,
                        payload: json!({
                            "status": "waiting",
                            "user_code": pending.user_code,
                            "verification_url": pending.verification_url,
                            "expires_at": pending.expires_at,
                            "api_url": pending.api_url,
                        }),
                    });
                }
                let mut payload = json!({
                    "status": "signed_out",
                    "cloud_origin": configured_cloud_origin(&config),
                });
                if let Some(removed) = removed_in_cloud_profile(&config) {
                    payload["removed_in_cloud"] = json!(true);
                    payload["previous_email"] = json!(removed.email);
                    payload["problem"] = json!(sign_in_state.last_problem().unwrap_or_else(|| {
                        "This machine was removed from the Cloud account. Connect again to link it."
                            .into()
                    }));
                } else if let Some(problem) = sign_in_state.last_problem() {
                    payload["problem"] = json!(problem);
                }
                Ok(RuntimeToolResult { ok: true, payload })
            }
            CloudAccountAction::Connect => {
                let _guard = sign_in_state.start_lock().lock().await;
                let config = self.config_projection.snapshot();
                if self_host_terminal_grants::required(&config) {
                    return Err(tool_error(
                        "private_relay_configured",
                        "This machine uses a private relay; remove it before signing in to Chariox Cloud.",
                    ));
                }
                if let Some(profile) = signed_in_profile(&config) {
                    if !self.live_relay_connected(&config).await {
                        self.dispatch_as_owner_agent(
                            &reach,
                            LocalDaemonRequest::ConnectCloudRelay(ConnectCloudRelayRequest),
                        )
                        .await?;
                    }
                    let refreshed = self.config_projection.snapshot();
                    let connected = self.live_relay_connected(&refreshed).await;
                    return Ok(RuntimeToolResult {
                        ok: true,
                        payload: json!({
                            "status": "signed_in",
                            "email": profile.email,
                            "api_url": profile.api_url,
                            "connected": connected,
                        }),
                    });
                }
                if let Some(pending) = sign_in_state.active_pending(now_epoch_ms()) {
                    return Ok(RuntimeToolResult {
                        ok: true,
                        payload: json!({
                            "status": "waiting",
                            "user_code": pending.user_code,
                            "verification_url": pending.verification_url,
                            "expires_at": pending.expires_at,
                            "api_url": pending.api_url,
                        }),
                    });
                }
                let api_url = configured_cloud_origin(&config).ok_or_else(|| {
                    tool_error(
                        "cloud_origin_missing",
                        "No Cloud address is set on this kernel; set CHARIOX_CLOUD_API_URL and restart it.",
                    )
                })?;
                let started_value = self
                    .dispatch_as_owner_agent(
                        &reach,
                        LocalDaemonRequest::StartCloudRelayLogin(StartCloudRelayLoginRequest {
                            api_url: api_url.clone(),
                            client_id: None,
                            client_alias: None,
                            machine_id: None,
                        }),
                    )
                    .await?;
                let started: LocalDaemonResponse =
                    serde_json::from_value(started_value).map_err(|_| {
                        tool_error(
                            "cloud_sign_in_failed",
                            "Unexpected response while starting Chariox Cloud sign-in.",
                        )
                    })?;
                let LocalDaemonResponse::CloudRelayLoginStarted { login } = started else {
                    return Err(tool_error(
                        "cloud_sign_in_failed",
                        "Unexpected response while starting Chariox Cloud sign-in.",
                    ));
                };
                if paired_cloud_origin(&login.verification_url).is_none() {
                    return Err(tool_error(
                        "invalid_verification_url",
                        "Chariox Cloud returned an invalid approval URL.",
                    ));
                }
                let expires_at_ms = parse_rfc3339_ms(&login.expires_at);
                let (attempt_id, cancel_rx) = sign_in_state.begin_attempt(
                    login.api_url.clone(),
                    login.user_code.clone(),
                    login.verification_url.clone(),
                    login.expires_at.clone(),
                    expires_at_ms,
                );
                let router = self.clone();
                let poller = tokio::spawn(async move {
                    poll_cloud_sign_in_until_done(
                        router,
                        attempt_id,
                        cancel_rx,
                        login,
                        expires_at_ms,
                    )
                    .await;
                });
                sign_in_state.attach_poller(attempt_id, poller.abort_handle());
                let snapshot = sign_in_state
                    .active_pending(now_epoch_ms())
                    .ok_or_else(|| {
                        tool_error(
                            "cloud_sign_in_expired",
                            "The code expired before sign-in could wait for approval.",
                        )
                    })?;
                Ok(RuntimeToolResult {
                    ok: true,
                    payload: json!({
                        "status": "waiting",
                        "user_code": snapshot.user_code,
                        "verification_url": snapshot.verification_url,
                        "expires_at": snapshot.expires_at,
                        "api_url": snapshot.api_url,
                    }),
                })
            }
            CloudAccountAction::Cancel => {
                let _guard = sign_in_state.start_lock().lock().await;
                let requested = sign_in_state.request_cancel();
                // Drain any single in-flight `/auth/device/poll` + profile-save step so an
                // already-approved credential is never dropped and we report the real state.
                let _step = sign_in_state.poll_step_lock().lock().await;
                if let Some(attempt_id) = requested {
                    let _ = sign_in_state.complete_cancel(attempt_id);
                }
                let config = self.config_projection.snapshot();
                if let Some(profile) = signed_in_profile(&config) {
                    return Err(tool_error(
                        "already_signed_in",
                        format!(
                            "Sign-in already completed for {}. Use action \"sign_out\" to disconnect.",
                            profile.email
                        ),
                    ));
                }
                if requested.is_none() {
                    return Err(tool_error(
                        "not_signing_in",
                        "No Cloud sign-in is in progress.",
                    ));
                }
                Ok(RuntimeToolResult {
                    ok: true,
                    payload: json!({
                        "status": "signed_out",
                        "cancelled": true,
                    }),
                })
            }
            CloudAccountAction::SignOut => {
                let _guard = sign_in_state.start_lock().lock().await;
                if let Some(attempt_id) = sign_in_state.request_cancel() {
                    let _step = sign_in_state.poll_step_lock().lock().await;
                    let _ = sign_in_state.complete_cancel(attempt_id);
                }
                let config = self.config_projection.snapshot();
                let Some(profile) = config.cloud_relay.as_ref() else {
                    return Err(tool_error(
                        "not_signed_in",
                        "This machine is not signed in to Cloud.",
                    ));
                };
                let email = profile.email.clone();
                self.dispatch_as_owner_agent(
                    &reach,
                    LocalDaemonRequest::LogoutCloudRelay(LogoutCloudRelayRequest {
                        revoke_client: false,
                        revoke_machine: false,
                    }),
                )
                .await?;
                sign_in_state.clear_problem();
                Ok(RuntimeToolResult {
                    ok: true,
                    payload: json!({
                        "status": "signed_out",
                        "signed_out": true,
                        "email": email,
                    }),
                })
            }
        }
    }
}

async fn poll_cloud_sign_in_until_done(
    router: CommandRouter,
    attempt_id: u64,
    mut cancel_rx: watch::Receiver<bool>,
    login: CloudRelayLoginStart,
    expires_at_ms: Option<i64>,
) {
    let sign_in_state = router.runtime_state.cloud_account_sign_in().clone();
    let mut interval_seconds = login.interval_seconds.max(1);
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(interval_seconds)) => {}
            _ = cancel_rx.wait_for(|&cancelled| cancelled) => return,
        }
        let approved = {
            let _step = sign_in_state.poll_step_lock().lock().await;
            if router.runtime_state.is_shutting_down()
                || !sign_in_state.is_attempt_active(attempt_id)
            {
                return;
            }
            if expires_at_ms.is_some_and(|exp| now_epoch_ms() >= exp) {
                sign_in_state.finish_attempt(
                    attempt_id,
                    Some("The code expired. Connect again to get a new one.".into()),
                );
                return;
            }
            let poll_result = execute_poll_cloud_relay_login_request(
                &router.runtime_state,
                &router.config_projection,
                PollCloudRelayLoginRequest {
                    api_url: login.api_url.clone(),
                    device_code: login.device_code.clone(),
                    supports_access_denied: Some(true),
                },
            )
            .await;
            match poll_result {
                Ok(LocalDaemonResponse::CloudRelayLoginPolled { result }) => match result.status {
                    CloudRelayLoginPollStatus::Approved => {
                        // Profile is already saved by execute_poll_cloud_relay_login_request:
                        // mark the attempt finished before starting the relay connection so
                        // `cancel` sees the saved profile instead of claiming cancellation.
                        sign_in_state.finish_attempt(attempt_id, None);
                        true
                    }
                    CloudRelayLoginPollStatus::AccessDenied => {
                        sign_in_state
                            .finish_attempt(attempt_id, Some("The sign-in was denied.".into()));
                        return;
                    }
                    CloudRelayLoginPollStatus::ExpiredToken => {
                        sign_in_state.finish_attempt(
                            attempt_id,
                            Some("The code expired. Connect again to get a new one.".into()),
                        );
                        return;
                    }
                    CloudRelayLoginPollStatus::AuthorizationPending => {
                        if let Some(next_interval) = result.interval_seconds {
                            interval_seconds = next_interval.max(1);
                        }
                        if !sign_in_state.is_attempt_active(attempt_id) {
                            return;
                        }
                        false
                    }
                },
                Ok(_) => {
                    sign_in_state.finish_attempt(
                        attempt_id,
                        Some("Unexpected response while waiting for Cloud approval.".into()),
                    );
                    return;
                }
                Err(error) => {
                    sign_in_state.finish_attempt(attempt_id, Some(error.to_string()));
                    return;
                }
            }
        };
        if approved {
            if !router.runtime_state.is_shutting_down() {
                if let Err(error) = execute_connect_cloud_relay_request(
                    &router.runtime_state,
                    &router.config_projection,
                    &router.provider_catalog_projection,
                    Arc::clone(&router.relay_state),
                    ConnectCloudRelayRequest,
                )
                .await
                {
                    tracing::warn!(
                        ?error,
                        "Cloud sign-in approved but initial relay connection failed; background connector will retry"
                    );
                }
            }
            return;
        }
    }
}
