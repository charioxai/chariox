//! Row 989: the release checks of the provider CLI installs this kernel launches, at start,
//! every six hours and when a client asks, and the owner's list, skip and apply requests.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use rand::Rng as _;
use tokio::sync::{mpsc, watch};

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

struct RecordsWatcher {
    _watcher: RecommendedWatcher,
    changed: mpsc::Receiver<()>,
}

async fn next_records_change(watcher: &mut Option<RecordsWatcher>) -> Option<()> {
    match watcher {
        Some(active) => active.changed.recv().await,
        None => std::future::pending().await,
    }
}

impl CommandRouter {
    pub(crate) async fn run_provider_update_checks(&self, mut shutdown: watch::Receiver<bool>) {
        let mut min_age = SCHEDULED_MIN_AGE;
        let mut records_watcher = self.start_records_watcher();
        loop {
            tokio::select! {
                _ = stopped(&mut shutdown) => return,
                () = self.check_provider_releases(min_age) => {}
            }
            if records_watcher.is_none() {
                records_watcher = self.start_records_watcher();
            }
            let jitter = rand::thread_rng().gen_range(Duration::ZERO..=CHECK_JITTER);
            let next_check = tokio::time::sleep(CHECK_INTERVAL + jitter);
            tokio::pin!(next_check);
            loop {
                tokio::select! {
                    _ = stopped(&mut shutdown) => return,
                    () = &mut next_check => {
                        min_age = SCHEDULED_MIN_AGE;
                        break;
                    }
                    () = self.provider_updates.check_requested() => {
                        min_age = REQUESTED_MIN_AGE;
                        break;
                    }
                    Some(()) = next_records_change(&mut records_watcher) => {
                        self.reload_provider_updates().await;
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn run_provider_update_records_watcher(
        &self,
        mut shutdown: watch::Receiver<bool>,
    ) {
        let mut records_watcher = self.start_records_watcher();
        loop {
            tokio::select! {
                _ = stopped(&mut shutdown) => return,
                Some(()) = next_records_change(&mut records_watcher) => {
                    self.reload_provider_updates().await;
                }
            }
        }
    }

    fn start_records_watcher(&self) -> Option<RecordsWatcher> {
        let kernel = self.serving_kernel().ok()?;
        if let Err(error) = kernel.remove_records_in_slice_home() {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "older provider update records stay in the slice's home; it cannot be backed up",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
        let dir = kernel.records_dir();
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        if let Err(error) = builder.create(&dir) {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "provider update records directory could not be prepared for watching",
                serde_json::json!({ "error": error.to_string() }),
            );
            return None;
        }
        let target_name = OsStr::new(ServingKernel::records_file_name()).to_os_string();
        let (tx, changed) = mpsc::channel(1);
        let mut watcher =
            match notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let relevant = match event {
                    Ok(event) if matches!(event.kind, EventKind::Access(_)) => false,
                    Ok(event) => {
                        event.need_rescan()
                            || event
                                .paths
                                .iter()
                                .any(|path| path.file_name() == Some(target_name.as_os_str()))
                    }
                    Err(_) => true,
                };
                if relevant {
                    let _ = tx.try_send(());
                }
            }) {
                Ok(watcher) => watcher,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.provider_updates",
                        "provider update records watcher could not start",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    return None;
                }
            };
        if let Err(error) = watcher.watch(&dir, RecursiveMode::NonRecursive) {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "provider update records directory could not be watched",
                serde_json::json!({ "error": error.to_string() }),
            );
            return None;
        }
        Some(RecordsWatcher {
            _watcher: watcher,
            changed,
        })
    }

    async fn reload_provider_updates(&self) {
        if let Err(error) = self
            .component_update_operation("reload shared provider updates", |kernel| kernel.list())
            .await
        {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "shared provider updates reload failed",
                serde_json::json!({ "error": error.to_string() }),
            );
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
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            let config = self.config_projection.snapshot();
            let owner = self.runtime_state.kernel_owner_user_id();
            crate::runtime::store::auto_update_store_apps(
                &config,
                &self.runtime_state,
                &owner,
                min_age == REQUESTED_MIN_AGE,
            )
            .await;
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
                if update.is_chariox_setup() {
                    let staging_kernel = kernel.clone();
                    let registries = Registries::official();
                    let staged = run_blocking("chariox update stage", move || {
                        let result = staging_kernel.stage_chariox(&update, &registries);
                        Ok((update, result))
                    })
                    .await;
                    match staged {
                        Ok((update, Ok(Ok(activated)))) => {
                            let target = activated.target_program.clone();
                            let requester = format!("chariox-update:{}", update.target_version());
                            if let Err(reason) =
                                crate::hot_reload::request_restart_into(requester, target).await
                            {
                                crate::logging::warn_with_fields(
                                    "daemon.provider_updates",
                                    "Chariox update hot reload refused; rolling back",
                                    serde_json::json!({
                                        "version": update.target_version(),
                                        "reason": reason,
                                    }),
                                );
                                match run_blocking("chariox update rollback", move || {
                                    kernel.rollback_chariox(&update, &activated, &reason)
                                })
                                .await
                                {
                                    Ok(outcome) => {
                                        provider_updates.publish(outcome);
                                    }
                                    Err(error) => crate::logging::warn_with_fields(
                                        "daemon.provider_updates",
                                        "Chariox update rollback did not record its end",
                                        serde_json::json!({ "error": error.to_string() }),
                                    ),
                                }
                            }
                        }
                        Ok((_, Ok(Err(outcome)))) => {
                            provider_updates.publish(outcome);
                        }
                        Ok((_, Err(error))) | Err(error) => crate::logging::warn_with_fields(
                            "daemon.provider_updates",
                            "Chariox update did not record its end; the next list settles it",
                            serde_json::json!({ "error": error.to_string() }),
                        ),
                    }
                    return;
                }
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
        let kernel = ServingKernel::new(&home, &config.host_machine_id, &config.daemon_id);
        let slice_private_root = std::env::var_os("CHARIOX_SLICE_PRIVATE_ROOT")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        Ok(match slice_private_root {
            Some(private_root) => kernel.in_slice(&private_root),
            None => kernel,
        })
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

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
#[path = "provider_updates_tests.rs"]
mod tests;
