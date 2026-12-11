//! Row 989: the release checks of the provider CLI installs this kernel launches, at start,
//! every six hours and when a client asks, and the owner's list, skip and apply requests.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rand::Rng as _;
use tokio::sync::watch;

use crate::error::DaemonError;
use crate::local::{
    ApplyComponentUpdateRequest, ComponentUpdateEntry, ListComponentUpdatesRequest,
    LocalDaemonResponse, SkipComponentUpdateRequest,
};
use crate::provider_updates::{Outcome, Registries, ServingKernel};

use super::provider_discovery::stopped;
use super::CommandRouter;

const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// Up to this much later, so the kernels of one machine do not all ask at the same moment.
const CHECK_JITTER: Duration = Duration::from_secs(30 * 60);
/// A scheduled check leaves an install alone that another kernel of this machine checked this recently.
const SCHEDULED_MIN_AGE: Duration = Duration::from_secs(60 * 60);
/// Every client of every kernel opening the panel costs at most one check a minute per install.
const REQUESTED_MIN_AGE: Duration = Duration::from_secs(60);

impl CommandRouter {
    pub(crate) async fn run_provider_update_checks(&self, mut shutdown: watch::Receiver<bool>) {
        let mut min_age = SCHEDULED_MIN_AGE;
        loop {
            tokio::select! {
                _ = stopped(&mut shutdown) => return,
                () = self.check_provider_releases(min_age) => {}
            }
            let jitter = rand::thread_rng().gen_range(Duration::ZERO..=CHECK_JITTER);
            tokio::select! {
                _ = stopped(&mut shutdown) => return,
                () = tokio::time::sleep(CHECK_INTERVAL + jitter) => min_age = SCHEDULED_MIN_AGE,
                () = self.provider_updates.check_requested() => min_age = REQUESTED_MIN_AGE,
            }
        }
    }

    async fn check_provider_releases(&self, min_age: Duration) {
        let min_age_ms = u64::try_from(min_age.as_millis()).unwrap_or(u64::MAX);
        let result = self
            .component_update_operation("provider release check", move |kernel| {
                // The kernel stopping ends the check: an unfinished one runs again at the next start.
                let _stops = crate::shutdown::stop_cancels_this_thread();
                kernel.check(&Registries::official(), min_age_ms)
            })
            .await;
        if let Err(error) = result {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "provider release check did not run",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }

    pub(super) async fn list_component_updates(
        &self,
        request: ListComponentUpdatesRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        if request.check_now {
            self.provider_updates.request_check();
        }
        let entries = self
            .component_update_operation("list component updates", |kernel| kernel.list())
            .await?;
        Ok(LocalDaemonResponse::ComponentUpdates { entries })
    }

    pub(super) async fn skip_component_update(
        &self,
        request: SkipComponentUpdateRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let entries = self
            .component_update_operation("skip component update", move |kernel| {
                kernel.skip(&request.install_id, &request.expected_available_version)
            })
            .await?;
        Ok(LocalDaemonResponse::ComponentUpdates { entries })
    }

    /// Answers at once with the install `applying`; the installer runs on, and its outcome
    /// reaches the owner's feeds as `component_updates_changed`.
    pub(super) async fn apply_component_update(
        &self,
        request: ApplyComponentUpdateRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let kernel = self.serving_kernel()?;
        let starting = kernel.clone();
        let (outcome, update) = run_blocking("apply component update", move || {
            starting.apply(&request.install_id, &request.expected_available_version)
        })
        .await?;
        let entries = self.provider_updates.publish(outcome);
        if let Some(update) = update {
            let provider_updates = Arc::clone(&self.provider_updates);
            tokio::spawn(async move {
                match run_blocking("provider update", move || kernel.finish(update)).await {
                    Ok(outcome) => {
                        provider_updates.publish(outcome);
                    }
                    Err(error) => crate::logging::warn_with_fields(
                        "daemon.provider_updates",
                        "provider update did not record its end; the next list settles it",
                        serde_json::json!({ "error": error.to_string() }),
                    ),
                }
            });
        }
        Ok(LocalDaemonResponse::ComponentUpdates { entries })
    }

    /// Runs one operation on the shared records off the async workers, then publishes its rows.
    async fn component_update_operation(
        &self,
        name: &'static str,
        operation: impl FnOnce(&ServingKernel) -> Result<Outcome, DaemonError> + Send + 'static,
    ) -> Result<Vec<ComponentUpdateEntry>, DaemonError> {
        let kernel = self.serving_kernel()?;
        let outcome = run_blocking(name, move || operation(&kernel)).await?;
        Ok(self.provider_updates.publish(outcome))
    }

    fn serving_kernel(&self) -> Result<ServingKernel, DaemonError> {
        let config = self.config_projection.snapshot();
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| DaemonError::MachineRequest {
                code: "component_updates_need_home".into(),
                message: "this kernel has no absolute HOME, where the kernels of this machine share provider updates; restart it with HOME set".into(),
            })?;
        Ok(ServingKernel::new(
            &home,
            &config.host_machine_id,
            &config.daemon_id,
        ))
    }

    pub(crate) fn follow_component_updates(&self) -> watch::Receiver<Vec<ComponentUpdateEntry>> {
        self.provider_updates.follow()
    }
}

async fn run_blocking<T: Send + 'static>(
    name: &'static str,
    operation: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
) -> Result<T, DaemonError> {
    crate::shutdown::spawn_blocking(name, operation)
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: name,
            message: error.to_string(),
        })?
}

#[cfg(test)]
#[path = "provider_updates_tests.rs"]
mod tests;
