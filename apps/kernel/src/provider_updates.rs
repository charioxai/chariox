//! Provider CLI updates (row 989): each kernel finds the installs it launches its provider CLIs
//! from, checks their official release channels at start, every six hours and when a client
//! asks, and reports one row per install. The person decides; nothing here installs anything.

mod install;
mod machine_records;
mod release;

use std::path::Path;

use sha2::{Digest, Sha256};
use tokio::sync::{watch, Notify};

use crate::error::DaemonError;
use crate::local::{ComponentUpdateEntry, ComponentUpdateStatus, InstallMethod};
use install::Install;
use machine_records::{InstallRecord, MachineRecords, Records};
pub(crate) use release::Registries;

/// The rows this kernel last reported, followed by its owner's feeds, and the wake-up of its
/// release check.
pub(crate) struct ProviderUpdates {
    rows: watch::Sender<Vec<ComponentUpdateEntry>>,
    check_requested: Notify,
}

impl ProviderUpdates {
    pub(crate) fn new() -> Self {
        Self {
            rows: watch::channel(Vec::new()).0,
            check_requested: Notify::new(),
        }
    }

    /// The rows from now on: each later change is seen once.
    pub(crate) fn follow(&self) -> watch::Receiver<Vec<ComponentUpdateEntry>> {
        self.rows.subscribe()
    }

    /// Requests made while one waits are the same request, so any number of open panels
    /// cost one check.
    pub(crate) fn request_check(&self) {
        self.check_requested.notify_one();
    }

    pub(crate) async fn check_requested(&self) {
        self.check_requested.notified().await;
    }

    /// Keeps the rows a change event carries; only a change of the shared records wakes feeds.
    pub(crate) fn publish(&self, outcome: Outcome) -> Vec<ComponentUpdateEntry> {
        let Outcome { entries, changed } = outcome;
        self.rows.send_if_modified(|rows| {
            rows.clone_from(&entries);
            changed
        });
        entries
    }
}

/// The rows after an operation, and whether it changed what the kernels of this machine share.
#[derive(Debug)]
pub(crate) struct Outcome {
    pub(crate) entries: Vec<ComponentUpdateEntry>,
    pub(crate) changed: bool,
}

/// This kernel on its machine: the installs it launches from and the records it shares about them.
pub(crate) struct ServingKernel {
    records: MachineRecords,
    machine_id: String,
    kernel_id: String,
}

struct Served {
    id: String,
    install: Install,
}

impl ServingKernel {
    pub(crate) fn new(home: &Path, machine_id: &str, kernel_id: &str) -> Self {
        Self {
            records: MachineRecords::new(home),
            machine_id: machine_id.to_string(),
            kernel_id: kernel_id.to_string(),
        }
    }

    pub(crate) fn list(&self) -> Result<Outcome, DaemonError> {
        let installs = self.installs();
        let (records, changed) = self
            .records
            .update(|records| self.serve(records, &installs))?;
        Ok(self.outcome(&installs, &records, changed))
    }

    /// Skips the release the person saw. A newer one shows again; a stale `expected` changes nothing.
    pub(crate) fn skip(&self, install_id: &str, expected: &str) -> Result<Outcome, DaemonError> {
        let installs = self.installs();
        let Some(served) = installs.iter().find(|served| served.id == install_id) else {
            return Err(DaemonError::MachineRequest {
                code: "component_install_not_served".into(),
                message: format!(
                    "this kernel launches no provider CLI from install `{install_id}`; list component updates again and skip a listed install"
                ),
            });
        };
        let (records, changed) = self.records.update(|records| {
            self.serve(records, &installs);
            if let Some(record) = records.get_mut(install_id) {
                if offered_release(&served.install, record).as_deref() == Some(expected) {
                    record.skipped_version = Some(expected.to_string());
                }
            }
        })?;
        Ok(self.outcome(&installs, &records, changed))
    }

    /// Reads the newest release of each install no kernel of this machine checked within
    /// `min_age_ms`. A failed read keeps the last answer and its time.
    pub(crate) fn check(
        &self,
        registries: &Registries,
        min_age_ms: u64,
    ) -> Result<Outcome, DaemonError> {
        let installs = self.installs();
        let known = self.records.read();
        let now_ms = crate::session::unix_epoch_ms();
        let mut found = Vec::new();
        for served in &installs {
            if crate::shutdown::cancelled() {
                break;
            }
            let checked_at = known
                .get(&served.id)
                .and_then(|record| record.last_checked_at_ms);
            if !release::tracked(&served.install.ownership)
                || checked_at.is_some_and(|at| now_ms.saturating_sub(at) < min_age_ms)
            {
                continue;
            }
            match release::latest_release(registries, &served.install.ownership) {
                Ok(version) => found.push((served.id.clone(), version)),
                Err(error) => crate::logging::warn_with_fields(
                    "daemon.provider_updates",
                    "provider release check failed; keeping the last answer",
                    serde_json::json!({
                        "component_id": served.install.component,
                        "install_method": served.install.ownership.method(),
                        "error": error,
                    }),
                ),
            }
        }
        let (records, changed) = self.records.update(|records| {
            self.serve(records, &installs);
            for (install_id, version) in found {
                if let Some(record) = records.get_mut(&install_id) {
                    record.latest_version = Some(version);
                    record.last_checked_at_ms = Some(now_ms);
                }
            }
        })?;
        Ok(self.outcome(&installs, &records, changed))
    }

    fn installs(&self) -> Vec<Served> {
        // A managed kernel launches the provider versions its release pins
        // (`deploy/runtime-release/provider-versions.env`); nobody updates them here.
        if crate::provider::managed_provider_isolation_required() {
            return Vec::new();
        }
        install::COMPONENTS
            .into_iter()
            .filter_map(install::launched_install)
            .map(|install| Served {
                id: install_id(&self.machine_id, &install.root),
                install,
            })
            .collect()
    }

    /// Joins this kernel to the installs it launches from. It launches one install per
    /// provider, so it leaves any install it no longer launches from.
    fn serve(&self, records: &mut Records, installs: &[Served]) {
        for served in installs {
            let record = records
                .entry(served.id.clone())
                .or_insert_with(|| InstallRecord::new(served.install.component));
            record
                .installed_version
                .clone_from(&served.install.installed_version);
            record.serving_kernel_ids.insert(self.kernel_id.clone());
        }
        for (install_id, record) in records.iter_mut() {
            if !installs.iter().any(|served| &served.id == install_id) {
                record.serving_kernel_ids.remove(&self.kernel_id);
            }
        }
        records.retain(|_, record| !record.serving_kernel_ids.is_empty());
    }

    fn outcome(&self, installs: &[Served], records: &Records, changed: bool) -> Outcome {
        let entries = installs
            .iter()
            .filter_map(|served| {
                let record = records.get(&served.id)?;
                Some(self.entry(served, record))
            })
            .collect();
        Outcome { entries, changed }
    }

    fn entry(&self, served: &Served, record: &InstallRecord) -> ComponentUpdateEntry {
        let install_method = served.install.ownership.method();
        let available_version = offered_release(&served.install, record);
        let (status, manual_instruction) = match (&available_version, install_method) {
            (None, _) => (ComponentUpdateStatus::Current, None),
            (Some(_), InstallMethod::Homebrew) => (
                ComponentUpdateStatus::Manual,
                served.install.ownership.manual_instruction(),
            ),
            (Some(_), _) => (ComponentUpdateStatus::Available, None),
        };
        ComponentUpdateEntry {
            install_id: served.id.clone(),
            machine_id: self.machine_id.clone(),
            component_id: served.install.component,
            serving_kernel_ids: record.serving_kernel_ids.iter().cloned().collect(),
            installed_version: served.install.installed_version.clone(),
            available_version,
            install_method,
            status,
            manual_instruction,
            last_checked_at_ms: record.last_checked_at_ms,
            revision: record.revision,
        }
    }
}

/// Stable for one install root on one machine, and no path: the root stays on the machine.
fn install_id(machine_id: &str, root: &Path) -> String {
    let mut digest = Sha256::new();
    digest.update(b"chariox-provider-install/v1\n");
    digest.update(machine_id.as_bytes());
    digest.update(b"\n");
    digest.update(root.as_os_str().as_encoded_bytes());
    let hex = digest
        .finalize()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("install-{hex}")
}

/// The release offered to the person: newer than the installed one and not skipped. An install
/// nobody can prove the owner of is never offered one.
fn offered_release(install: &Install, record: &InstallRecord) -> Option<String> {
    let latest = record.latest_version.as_deref()?;
    let installed = install.installed_version.as_deref()?;
    (release::tracked(&install.ownership)
        && newer(latest, installed)
        && record.skipped_version.as_deref() != Some(latest))
    .then(|| latest.to_string())
}

/// Dotted numeric releases only: a pre-release or an unreadable version is never newer.
fn newer(candidate: &str, installed: &str) -> bool {
    let numeric = |version: &str| {
        version
            .split('.')
            .map(|part| part.parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()
    };
    match (numeric(candidate), numeric(installed)) {
        (Some(candidate), Some(installed)) => candidate > installed,
        _ => false,
    }
}

#[cfg(test)]
mod tests;
