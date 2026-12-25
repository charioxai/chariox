// Generated upper facade for split module `managed_bootstrap`.
pub use chariox_kernel_base::managed_bootstrap::*;

pub(crate) mod supervisor;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;

use std::thread;

use chrono::Utc;

use crate::error::DaemonError;

pub fn run_from_env() -> Result<(), DaemonError> {
    let topology = managed_provider_topology()?;
    supervisor::initialize_managed_docker_broker();
    let cloud = cloud::HttpBootstrapCloudClient::default();
    let mut retry_delay = MIN_PREPARE_RETRY_DELAY;
    loop {
        let prepared = state::BootstrapConfig::from_env().and_then(|config| {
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
