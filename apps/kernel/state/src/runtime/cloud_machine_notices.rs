// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Reads the owner's machines from the connected service while one of them can still report an
//! event, and raises each event in the person's Inbox (`person_inbox::cloud_machine`). The service
//! never pushes to an idle kernel, so the kernel reads. With nothing that can report an event the
//! loop waits for a machine request through this kernel or a change of Cloud enrollment instead of
//! reading.
use std::time::Duration;

use crate::error::DaemonError;
use crate::local::{ControlPlaneRequest, ControlPlaneResponse};
use crate::runtime::person_inbox::cloud_machine::needs_watching;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;

/// How often the owner's machines are read while one can report an event (Miguel 11-25 03:0xZ: ok).
const READ_INTERVAL: Duration = Duration::from_secs(30);
/// A failed read waits twice as long each time, up to this.
const MAX_FAILURE_DELAY: Duration = Duration::from_secs(300);

/// A request through this kernel that can change the owner's machines. Held for the length of the
/// request; the owner's machines are read after it ends.
pub struct MachinesMayHaveChanged {
    config_projection: DaemonConfigProjectionStore,
}

/// Reads of the machine list, a machine or a job change nothing and wake nothing.
pub fn after(
    state: &KernelRuntimeState,
    request: &ControlPlaneRequest,
) -> Option<MachinesMayHaveChanged> {
    use ControlPlaneRequest::*;
    matches!(
        request,
        Acquire { .. }
            | AcquireJob { .. }
            | Release { .. }
            | Start { .. }
            | Stop { .. }
            | StartSavedState { .. }
            | DeleteSavedState { .. }
    )
    .then(|| MachinesMayHaveChanged {
        config_projection: state.owned.config_projection.clone(),
    })
}

impl Drop for MachinesMayHaveChanged {
    fn drop(&mut self) {
        self.config_projection.wake_cloud_machine_notices();
    }
}

fn failure_delay(failures: u32) -> Duration {
    READ_INTERVAL
        .saturating_mul(2u32.saturating_pow(failures.saturating_sub(1)))
        .min(MAX_FAILURE_DELAY)
}

impl KernelRuntimeState {
    pub async fn run_cloud_machine_notices(&self) {
        let mut failures = 0u32;
        loop {
            let generation = self
                .owned
                .config_projection
                .cloud_machine_notices_generation();
            match crate::runtime::cpu_attribution::instrument_future(
                crate::runtime::cpu_attribution::CpuSubsystem::Pollers,
                self.read_cloud_machines(),
            )
            .await
            {
                Ok(Watch::Poll) => {
                    failures = 0;
                    self.wait_or_machine_request(generation, READ_INTERVAL)
                        .await;
                }
                Ok(Watch::Idle) => {
                    failures = 0;
                    self.owned
                        .config_projection
                        .wait_for_cloud_machine_notices_wake(generation)
                        .await;
                }
                Err(error) => {
                    failures = failures.saturating_add(1);
                    if failures == 1 {
                        crate::logging::warn_with_fields(
                            "cloud.machine_notices",
                            "could not read the owner's machines; retrying with a longer wait each time",
                            serde_json::json!({ "error": error.to_string() }),
                        );
                    }
                    self.wait_or_machine_request(generation, failure_delay(failures))
                        .await;
                }
            }
        }
    }

    async fn wait_or_machine_request(&self, seen_generation: u64, delay: Duration) {
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = self
                .owned
                .config_projection
                .wait_for_cloud_machine_notices_wake(seen_generation) => {}
        }
    }

    async fn read_cloud_machines(&self) -> Result<Watch, DaemonError> {
        let config = self.config_snapshot().await;
        let Some(profile) = crate::runtime::cloud_relay_control::active_cloud_profile(&config)
        else {
            return Ok(Watch::Idle);
        };
        let Some(credential) = profile
            .kernel_credential
            .as_deref()
            .filter(|c| !c.is_empty())
        else {
            return Ok(Watch::Idle);
        };
        // The shared reader drops the per-row request ids the strict machine rows do not carry.
        let response = crate::runtime::control_plane::post_cloud_control_plane(
            profile.api_url.clone(),
            crate::runtime::control_plane::cloud_request_body(
                &profile.account_id,
                credential,
                &ControlPlaneRequest::List {},
            ),
        )
        .await?
        .response;
        let ControlPlaneResponse::Machines { machines, .. } = response else {
            return Err(DaemonError::LocalTransport {
                operation: "cloud_machine_notices",
                message: "The connected service answered the machine list with another response"
                    .into(),
            });
        };
        self.reconcile_cloud_machine_notices(&machines)?;
        Ok(
            if needs_watching(&machines, crate::session::unix_epoch_ms()) {
                Watch::Poll
            } else {
                Watch::Idle
            },
        )
    }
}

enum Watch {
    Poll,
    Idle,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_reads_wait_longer_each_time_up_to_the_cap() {
        let waits: Vec<_> = (1..=6).map(|n| failure_delay(n).as_secs()).collect();
        assert_eq!(waits, [30, 60, 120, 240, 300, 300]);
    }

    #[tokio::test]
    async fn enrollment_wake_is_scoped_to_each_kernel_and_survives_in_flight_read() {
        let kernel_a = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let kernel_b = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());

        let gen_a = kernel_a.cloud_machine_notices_generation();
        let gen_b = kernel_b.cloud_machine_notices_generation();

        // A wake on kernel_b must not wake kernel_a or steal its permit.
        kernel_b.wake_cloud_machine_notices();
        assert_eq!(kernel_a.cloud_machine_notices_generation(), gen_a);
        assert_ne!(kernel_b.cloud_machine_notices_generation(), gen_b);
        assert!(
            tokio::time::timeout(
                Duration::from_millis(50),
                kernel_a.wait_for_cloud_machine_notices_wake(gen_a),
            )
            .await
            .is_err(),
            "kernel_b's wake must not wake kernel_a"
        );

        // An enrollment change arriving while kernel_a's read is in flight (after gen_a was
        // sampled and before wait_for_cloud_machine_notices_wake is entered) is never lost.
        kernel_a.wake_cloud_machine_notices();
        tokio::time::timeout(
            Duration::from_millis(100),
            kernel_a.wait_for_cloud_machine_notices_wake(gen_a),
        )
        .await
        .expect("kernel_a must wake immediately when its generation already advanced");
    }
}
