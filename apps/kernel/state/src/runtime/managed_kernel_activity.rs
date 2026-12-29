// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::time::Duration;

use hmac::{Hmac, Mac};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
use crate::error::DaemonError;
use crate::managed_bootstrap::ConfirmedManagedKernelRegistration;
use crate::runtime::cloud_api_client::post_cloud_json;
use crate::runtime::state::KernelRuntimeState;

pub const ACTIVITY_ENDPOINT: &str = "/v1/kernels/activity";
pub const MAX_ACTIVITY_SEQUENCE: u32 = 2_147_483_647;
pub const MIN_RETRY_DELAY: Duration = Duration::from_secs(1);
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);

pub struct ManagedKernelActivityReporter {
    pub binding: ManagedKernelActivityBinding,
    #[cfg(any(test, feature = "test-support"))]
    pub confirmation_wait_started: Option<tokio::sync::mpsc::UnboundedSender<Duration>>,
    #[cfg(any(test, feature = "test-support"))]
    pub persistence_retry_started: Option<tokio::sync::mpsc::UnboundedSender<Duration>>,
}

pub struct ManagedKernelActivityBinding {
    pub api_url: String,
    pub account_id: String,
    pub resource_id: String,
    pub machine_id: String,
    pub kernel_id: String,
    pub machine_credential: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedActivity {
    pub sequence: u32,
    pub working_agent_count: u8,
    pub activity_changed_at_ms: u64,
}

#[derive(Debug, Default)]
pub struct ActivityCursor {
    pub accepted: Option<AcceptedActivity>,
    pub pending: Option<AcceptedActivity>,
    pub requires_confirmation: bool,
    pub accepted_local_transition_sequence: Option<u64>,
    pub pending_local_transition_sequence: Option<u64>,
    pub confirmed_local_transition_sequence: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedActivity<'a> {
    pub account_id: &'a str,
    pub environment_id: &'a str,
    pub kernel_id: &'a str,
    pub machine_id: &'a str,
    pub activity_changed_at: &'a str,
    pub working_agent_count: u8,
    pub sequence: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportActivityResponse {
    pub accepted_sequence: u32,
    pub working_agent_count: u8,
}

impl ManagedKernelActivityReporter {
    pub fn from_runtime(
        config: &DaemonConfig,
        registration: Option<&ConfirmedManagedKernelRegistration>,
    ) -> Result<Option<Self>, DaemonError> {
        let Some(registration) = registration else {
            return Ok(None);
        };
        let profile = config
            .cloud_relay
            .as_ref()
            .ok_or_else(|| activity_error("confirmed managed kernel has no Cloud relay profile"))?;
        let binding = ManagedKernelActivityBinding::from_runtime(config, registration, profile)?;
        Ok(Some(Self {
            binding,
            #[cfg(any(test, feature = "test-support"))]
            confirmation_wait_started: None,
            #[cfg(any(test, feature = "test-support"))]
            persistence_retry_started: None,
        }))
    }

    pub async fn run(
        self,
        runtime: KernelRuntimeState,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), DaemonError> {
        let mut cursor = ActivityCursor::default();
        let mut persistence_retry_delay = MIN_RETRY_DELAY;
        loop {
            if *shutdown.borrow() {
                return Ok(());
            }
            match runtime.ensure_managed_activity_tracking(&self.binding.kernel_id) {
                Ok(()) => break,
                Err(error) => {
                    if !self
                        .wait_for_persistence_retry(
                            error,
                            &mut shutdown,
                            &mut persistence_retry_delay,
                        )
                        .await
                    {
                        return Ok(());
                    }
                }
            }
        }
        persistence_retry_delay = MIN_RETRY_DELAY;
        let Some((mut change_sequence, mut observation, mut local_transition_sequence)) = self
            .retry_activity_snapshot(&runtime, &mut shutdown, &mut persistence_retry_delay, None)
            .await
        else {
            return Ok(());
        };
        let mut retry_delay = MIN_RETRY_DELAY;
        let mut confirmation_delay = MIN_RETRY_DELAY;

        loop {
            if *shutdown.borrow() {
                return Ok(());
            }

            if let Some(report) =
                cursor.next_report_with_transition(observation, local_transition_sequence)?
            {
                match self.report(report).await {
                    Ok(response) => {
                        let accepted = cursor.accept_response(response)?;
                        if let Some(confirmed_transition_sequence) =
                            cursor.take_confirmed_local_transition_sequence()
                        {
                            runtime.confirm_managed_activity_report(
                                accepted.sequence,
                                confirmed_transition_sequence,
                                crate::runtime::state::ManagedActivityObservation {
                                    working_agent_count: report.working_agent_count,
                                    changed_at_ms: report.activity_changed_at_ms,
                                },
                            );
                        }
                        crate::logging::info_with_fields(
                            "managed_kernel.activity",
                            "managed kernel activity accepted",
                            serde_json::json!({
                                "resource_id": self.binding.resource_id,
                                "machine_id": self.binding.machine_id,
                                "kernel_id": self.binding.kernel_id,
                                "sequence": accepted.sequence,
                                "working_agent_count": accepted.working_agent_count,
                            }),
                        );
                        // A newer Cloud cursor has its own confirmation backoff. After
                        // an accepted report, sample once at the end of the minimum gap.
                        if !cursor.requires_confirmation
                            && !wait_to_report(&mut shutdown, MIN_RETRY_DELAY).await
                        {
                            return Ok(());
                        }
                        let Some(snapshot) = self
                            .retry_activity_snapshot(
                                &runtime,
                                &mut shutdown,
                                &mut persistence_retry_delay,
                                None,
                            )
                            .await
                        else {
                            return Ok(());
                        };
                        (change_sequence, observation, local_transition_sequence) = snapshot;
                        retry_delay = MIN_RETRY_DELAY;
                        if cursor.requires_confirmation {
                            crate::logging::warn_with_fields(
                                "managed_kernel.activity",
                                "Cloud activity cursor remains ahead; confirmation will be delayed",
                                serde_json::json!({
                                    "resource_id": self.binding.resource_id,
                                    "machine_id": self.binding.machine_id,
                                    "kernel_id": self.binding.kernel_id,
                                    "sequence": accepted.sequence,
                                    "confirmation_delay_ms": confirmation_delay.as_millis(),
                                }),
                            );
                            #[cfg(any(test, feature = "test-support"))]
                            if let Some(wait_started) = &self.confirmation_wait_started {
                                let _ = wait_started.send(confirmation_delay);
                            }
                            let sleep = tokio::time::sleep(jittered(confirmation_delay));
                            tokio::pin!(sleep);
                            let snapshot_error = loop {
                                tokio::select! {
                                    changed = shutdown.changed() => {
                                        if changed.is_err() || *shutdown.borrow() {
                                            return Ok(());
                                        }
                                    }
                                    transition = runtime.wait_for_managed_activity_transition_after(
                                        change_sequence,
                                        observation,
                                    ) => {
                                        confirmation_delay = MIN_RETRY_DELAY;
                                        break transition.err();
                                    }
                                    _ = &mut sleep => {
                                        confirmation_delay = confirmation_delay
                                            .saturating_mul(2)
                                            .min(MAX_RETRY_DELAY);
                                        break None;
                                    }
                                }
                            };
                            let Some(snapshot) = self
                                .retry_activity_snapshot(
                                    &runtime,
                                    &mut shutdown,
                                    &mut persistence_retry_delay,
                                    snapshot_error,
                                )
                                .await
                            else {
                                return Ok(());
                            };
                            (change_sequence, observation, local_transition_sequence) = snapshot;
                        } else {
                            confirmation_delay = MIN_RETRY_DELAY;
                        }
                        continue;
                    }
                    Err(error) => {
                        let mut wait = jittered(retry_delay);
                        if let DaemonError::LocalTransport {
                            operation: "cloud relay request",
                            message,
                        } = &error
                        {
                            if message.starts_with("cloud relay request failed with 429") {
                                // A refusal is definitive. Reuse its sequence for the newest
                                // observation. A lost acknowledgement must replay unchanged.
                                cursor.pending = None;
                                cursor.pending_local_transition_sequence = None;
                                if let Some(after) =
                                    crate::boundary_helpers::cloud_retry_hint(message)
                                {
                                    wait = after.max(MIN_RETRY_DELAY);
                                }
                            }
                        }
                        crate::logging::warn_with_fields(
                            "managed_kernel.activity",
                            "managed kernel activity report failed; reporter will retry",
                            serde_json::json!({
                                "resource_id": self.binding.resource_id,
                                "machine_id": self.binding.machine_id,
                                "kernel_id": self.binding.kernel_id,
                                "sequence": report.sequence,
                                "working_agent_count": report.working_agent_count,
                                "retry_delay_ms": wait.as_millis(),
                                "error": error.to_string(),
                            }),
                        );
                        if !wait_to_report(&mut shutdown, wait).await {
                            return Ok(());
                        }
                        retry_delay = retry_delay.saturating_mul(2).min(MAX_RETRY_DELAY);
                        let Some(snapshot) = self
                            .retry_activity_snapshot(
                                &runtime,
                                &mut shutdown,
                                &mut persistence_retry_delay,
                                None,
                            )
                            .await
                        else {
                            return Ok(());
                        };
                        (change_sequence, observation, local_transition_sequence) = snapshot;
                        continue;
                    }
                }
            }

            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return Ok(());
                    }
                }
                transition = runtime.wait_for_managed_activity_transition_after(
                    change_sequence,
                    observation,
                ) => {
                    let snapshot = match transition {
                        Ok(snapshot) => Some(snapshot),
                        Err(error) => self
                            .retry_activity_snapshot(
                                &runtime,
                                &mut shutdown,
                                &mut persistence_retry_delay,
                                Some(error),
                            )
                            .await,
                    };
                    let Some(snapshot) = snapshot else {
                        return Ok(());
                    };
                    (change_sequence, observation, local_transition_sequence) = snapshot;
                    retry_delay = MIN_RETRY_DELAY;
                    confirmation_delay = MIN_RETRY_DELAY;
                }
            }
        }
    }

    pub async fn retry_activity_snapshot(
        &self,
        runtime: &KernelRuntimeState,
        shutdown: &mut tokio::sync::watch::Receiver<bool>,
        retry_delay: &mut Duration,
        mut first_error: Option<DaemonError>,
    ) -> Option<(u64, crate::runtime::state::ManagedActivityObservation, u64)> {
        loop {
            if *shutdown.borrow() {
                return None;
            }
            let snapshot = match first_error.take() {
                Some(error) => Err(error),
                None => runtime.managed_activity_report_snapshot_with_transition(),
            };
            match snapshot {
                Ok(snapshot) => {
                    *retry_delay = MIN_RETRY_DELAY;
                    return Some(snapshot);
                }
                Err(error) => {
                    if !self
                        .wait_for_persistence_retry(error, shutdown, retry_delay)
                        .await
                    {
                        return None;
                    }
                }
            }
        }
    }

    pub async fn wait_for_persistence_retry(
        &self,
        error: DaemonError,
        shutdown: &mut tokio::sync::watch::Receiver<bool>,
        retry_delay: &mut Duration,
    ) -> bool {
        crate::logging::warn_with_fields(
            "managed_kernel.activity",
            "managed activity persistence unavailable; reporter will retry",
            serde_json::json!({
                "resource_id": self.binding.resource_id,
                "machine_id": self.binding.machine_id,
                "kernel_id": self.binding.kernel_id,
                "retry_delay_ms": (*retry_delay).as_millis(),
                "error": error.to_string(),
            }),
        );
        #[cfg(any(test, feature = "test-support"))]
        if let Some(retry_started) = &self.persistence_retry_started {
            let _ = retry_started.send(*retry_delay);
        }
        let sleep = tokio::time::sleep(jittered(*retry_delay));
        tokio::pin!(sleep);
        tokio::select! {
            changed = shutdown.changed() => changed.is_ok() && !*shutdown.borrow(),
            _ = &mut sleep => {
                *retry_delay = (*retry_delay).saturating_mul(2).min(MAX_RETRY_DELAY);
                true
            }
        }
    }

    pub async fn report(
        &self,
        report: AcceptedActivity,
    ) -> Result<ReportActivityResponse, DaemonError> {
        let activity_changed_at = canonical_activity_timestamp(report.activity_changed_at_ms)?;
        let signature = activity_signature(
            &self.binding,
            report.sequence,
            report.working_agent_count,
            &activity_changed_at,
        )?;
        let mut payload = signed_activity_value(
            &self.binding,
            report.sequence,
            report.working_agent_count,
            &activity_changed_at,
        )?;
        payload["machineCredential"] = self.binding.machine_credential.clone().into();
        payload["signature"] = signature.into();
        post_cloud_json(self.binding.api_url.clone(), ACTIVITY_ENDPOINT, payload).await
    }
}

impl ManagedKernelActivityBinding {
    pub fn from_runtime(
        config: &DaemonConfig,
        registration: &ConfirmedManagedKernelRegistration,
        profile: &PersistedCloudRelayProfile,
    ) -> Result<Self, DaemonError> {
        let machine_id = profile.machine_id.as_deref().ok_or_else(|| {
            activity_error("confirmed managed kernel has no Cloud Machine identity")
        })?;
        let machine_credential = profile.machine_credential.as_deref().ok_or_else(|| {
            activity_error("confirmed managed kernel has no Cloud Machine credential")
        })?;
        if profile.api_url.trim().is_empty()
            || profile.account_id.trim().is_empty()
            || machine_credential.trim().is_empty()
            || registration.environment_id.trim().is_empty()
            || registration.machine_id != machine_id
            || registration.machine_id != config.host_machine_id
            || registration.kernel_id != config.daemon_id
        {
            return Err(activity_error(
                "managed activity identity does not match the confirmed kernel registration",
            ));
        }
        Ok(Self {
            api_url: profile.api_url.trim_end_matches('/').to_string(),
            account_id: profile.account_id.clone(),
            resource_id: registration.environment_id.clone(),
            machine_id: machine_id.to_string(),
            kernel_id: registration.kernel_id.clone(),
            machine_credential: machine_credential.to_string(),
        })
    }
}

impl ActivityCursor {
    pub fn next_report_with_transition(
        &mut self,
        observation: crate::runtime::state::ManagedActivityObservation,
        local_transition_sequence: u64,
    ) -> Result<Option<AcceptedActivity>, DaemonError> {
        let report =
            self.next_report_for_transition(observation, Some(local_transition_sequence))?;
        if report.is_some() && self.pending_local_transition_sequence.is_none() {
            self.pending_local_transition_sequence = Some(local_transition_sequence);
        }
        Ok(report)
    }

    pub fn take_confirmed_local_transition_sequence(&mut self) -> Option<u64> {
        self.confirmed_local_transition_sequence.take()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn next_report(
        &mut self,
        observation: crate::runtime::state::ManagedActivityObservation,
    ) -> Result<Option<AcceptedActivity>, DaemonError> {
        self.next_report_for_transition(observation, None)
    }

    pub fn next_report_for_transition(
        &mut self,
        observation: crate::runtime::state::ManagedActivityObservation,
        local_transition_sequence: Option<u64>,
    ) -> Result<Option<AcceptedActivity>, DaemonError> {
        if let Some(pending) = self.pending {
            return Ok(Some(pending));
        }
        let report = match self.accepted {
            None => AcceptedActivity {
                sequence: 1,
                working_agent_count: observation.working_agent_count,
                activity_changed_at_ms: observation.changed_at_ms,
            },
            Some(accepted)
                if accepted.working_agent_count == observation.working_agent_count
                    && accepted.activity_changed_at_ms == observation.changed_at_ms
                    && local_transition_sequence.is_none_or(|sequence| {
                        self.accepted_local_transition_sequence == Some(sequence)
                    })
                    && !self.requires_confirmation =>
            {
                return Ok(None);
            }
            Some(accepted) if accepted.sequence < MAX_ACTIVITY_SEQUENCE => AcceptedActivity {
                sequence: accepted.sequence + 1,
                working_agent_count: observation.working_agent_count,
                activity_changed_at_ms: observation.changed_at_ms,
            },
            Some(_) => return Err(activity_error("managed activity sequence is exhausted")),
        };
        self.pending = Some(report);
        Ok(Some(report))
    }

    pub fn accept_response(
        &mut self,
        response: ReportActivityResponse,
    ) -> Result<AcceptedActivity, DaemonError> {
        self.confirmed_local_transition_sequence = None;
        let pending = self.pending.ok_or_else(|| {
            activity_error("Cloud returned managed activity without a pending report")
        })?;
        if response.accepted_sequence < pending.sequence
            || response.accepted_sequence > MAX_ACTIVITY_SEQUENCE
        {
            return Err(activity_error(
                "Cloud returned an invalid managed activity result",
            ));
        }
        let accepted = AcceptedActivity {
            sequence: response.accepted_sequence,
            working_agent_count: response.working_agent_count,
            activity_changed_at_ms: pending.activity_changed_at_ms,
        };
        if response.accepted_sequence == pending.sequence
            && response.working_agent_count == pending.working_agent_count
        {
            self.confirmed_local_transition_sequence = self.pending_local_transition_sequence;
            self.accepted_local_transition_sequence = self.pending_local_transition_sequence;
        } else {
            self.accepted_local_transition_sequence = None;
        }
        self.requires_confirmation = response.accepted_sequence > pending.sequence;
        self.accepted = Some(accepted);
        self.pending = None;
        self.pending_local_transition_sequence = None;
        Ok(accepted)
    }
}

pub fn signed_activity_value(
    binding: &ManagedKernelActivityBinding,
    sequence: u32,
    working_agent_count: u8,
    activity_changed_at: &str,
) -> Result<serde_json::Value, DaemonError> {
    let value = serde_json::to_value(&SignedActivity {
        account_id: &binding.account_id,
        environment_id: &binding.resource_id,
        kernel_id: &binding.kernel_id,
        machine_id: &binding.machine_id,
        activity_changed_at,
        working_agent_count,
        sequence,
    })
    .map_err(|error| activity_error(format!("could not encode managed activity: {error}")))?;
    Ok(value)
}

pub fn activity_signature(
    binding: &ManagedKernelActivityBinding,
    sequence: u32,
    working_agent_count: u8,
    activity_changed_at: &str,
) -> Result<String, DaemonError> {
    let value = signed_activity_value(binding, sequence, working_agent_count, activity_changed_at)?;
    // Sort explicitly so the signature does not depend on serde_json's map feature flags.
    let fields: std::collections::BTreeMap<_, _> = value
        .as_object()
        .expect("activity is an object")
        .iter()
        .collect();
    let canonical = serde_json::to_string(&fields)
        .map_err(|error| activity_error(format!("could not encode managed activity: {error}")))?;
    let mut mac = Hmac::<Sha256>::new_from_slice(binding.machine_credential.as_bytes())
        .map_err(|error| activity_error(format!("could not sign managed activity: {error}")))?;
    mac.update(canonical.as_bytes());
    Ok(format!("sha256:{:x}", mac.finalize().into_bytes()))
}

pub fn canonical_activity_timestamp(timestamp_ms: u64) -> Result<String, DaemonError> {
    let timestamp_ms = i64::try_from(timestamp_ms)
        .map_err(|_| activity_error("managed activity timestamp overflows i64"))?;
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(timestamp_ms)
        .ok_or_else(|| activity_error("managed activity timestamp is invalid"))
        .map(|timestamp| timestamp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// Changes accrue in the activity journal. Only shutdown can interrupt this wait.
async fn wait_to_report(
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    delay: Duration,
) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => true,
        _ = shutdown.wait_for(|stop| *stop) => false,
    }
}

pub fn jittered(delay: Duration) -> Duration {
    let maximum_jitter_ms = (delay.as_millis() / 4).min(u64::MAX as u128) as u64;
    let jitter_ms = rand::thread_rng().gen_range(0..=maximum_jitter_ms);
    delay.saturating_add(Duration::from_millis(jitter_ms))
}

pub fn activity_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "report managed kernel activity",
        message: message.into(),
    }
}
