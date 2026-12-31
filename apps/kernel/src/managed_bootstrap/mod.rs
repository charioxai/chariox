// Generated upper facade for split module `managed_bootstrap`.
pub use chariox_kernel_base::managed_bootstrap::*;

pub(crate) mod supervisor;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;

use std::thread;
use std::time::Duration;

use chrono::Utc;

use crate::error::DaemonError;

const ENROLLMENT_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Trying again cannot help a machine that was never signed up and has a blank enrollment file.
/// Ending the program would not help either: systemd starts it again. So it says so once and waits.
fn wait_for_an_enrollment(
    config: &state::BootstrapConfig,
    poll_interval: Duration,
    say: impl FnOnce(&str),
) {
    let Some(refusal) = blank_enrollment_refusal(config) else {
        return;
    };
    say(&refusal.to_string());
    while blank_enrollment_refusal(config).is_some() {
        thread::sleep(poll_interval);
    }
}

pub fn run_from_env() -> Result<(), DaemonError> {
    let topology = managed_provider_topology()?;
    supervisor::initialize_managed_docker_broker();
    let cloud = cloud::HttpBootstrapCloudClient::default();
    let mut retry_delay = MIN_PREPARE_RETRY_DELAY;
    loop {
        let prepared = state::BootstrapConfig::from_env().and_then(|config| {
            wait_for_an_enrollment(&config, ENROLLMENT_POLL_INTERVAL, |refusal| {
                eprintln!("{refusal}");
                crate::logging::error_with_fields(
                    "managed_bootstrap.not_signed_up",
                    refusal,
                    serde_json::json!({}),
                );
            });
            prepare_managed_kernel(&config, &cloud, Utc::now()).map(|prepared| (config, prepared))
        });
        match prepared {
            Ok((config, prepared)) => {
                supervisor::supervise_kernel(
                    &config,
                    &prepared.release,
                    prepared.confirmation,
                    &cloud,
                    topology,
                )?;
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "managed_bootstrap.prepare_failed",
                    "managed kernel bootstrap preparation failed; supervisor will retry",
                    serde_json::json!({
                        "error": error.to_string(),
                        "retry_delay_ms": retry_delay.as_millis(),
                    }),
                );
            }
        }
        thread::sleep(jittered(retry_delay));
        retry_delay = retry_delay.saturating_mul(2).min(MAX_PREPARE_RETRY_DELAY);
    }
}
