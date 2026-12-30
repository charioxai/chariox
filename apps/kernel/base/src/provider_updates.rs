// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Provider CLI updates (row 989): each kernel finds the installs it launches its provider CLIs
//! from, checks their official release channels at start, every six hours and when a client
//! asks, and reports one row per install and one for itself. The person decides: only their
//! explicit update runs an install's own installer.

mod apply;
mod chariox;
mod install;
mod machine_records;
mod release;

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tokio::sync::{watch, Notify};

use crate::error::DaemonError;
use crate::local::{ComponentId, ComponentUpdateEntry, ComponentUpdateStatus, InstallMethod};
pub use chariox::{open_verified_installed_setup, ActivatedCharioxUpdate, VerifiedSetupExecutable};
use install::{Install, Installer, UpdatePath};
use machine_records::{Applying, InstallRecord, MachineRecords, Records};
pub use release::Registries;

/// The command that brings the OpenCode of `executable` to version 2.
pub fn opencode_2_command(executable: &Path) -> String {
    install::opencode_2_command(executable)
}

/// The rows this kernel last reported, followed by its owner's feeds, and the wake-up of its
/// release check.
pub struct ProviderUpdates {
    rows: watch::Sender<Vec<ComponentUpdateEntry>>,
    check_requested: Notify,
}

impl Default for ProviderUpdates {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderUpdates {
    pub fn new() -> Self {
        Self {
            rows: watch::channel(Vec::new()).0,
            check_requested: Notify::new(),
        }
    }

    /// The rows from now on: each later change is seen once.
    pub fn follow(&self) -> watch::Receiver<Vec<ComponentUpdateEntry>> {
        self.rows.subscribe()
    }

    /// Requests made while one waits are the same request, so any number of open panels
    /// cost one check.
    pub fn request_check(&self) {
        self.check_requested.notify_one();
    }

    pub async fn check_requested(&self) {
        self.check_requested.notified().await;
    }

    /// Keeps the rows a change event carries and wakes feeds whenever this kernel's published
    /// rows differ from what it last published.
    pub fn publish(&self, outcome: Outcome) -> Vec<ComponentUpdateEntry> {
        let Outcome { entries, .. } = outcome;
        self.rows.send_if_modified(|rows| {
            if *rows == entries {
                return false;
            }
            rows.clone_from(&entries);
            true
        });
        entries
    }
}

/// The rows after an operation, and whether it changed what the kernels of this machine share.
#[derive(Debug)]
pub struct Outcome {
    pub entries: Vec<ComponentUpdateEntry>,
    #[cfg(any(test, feature = "test-support"))]
    pub changed: bool,
}

/// This kernel on its machine: the installs it launches from and the records it shares about them.
#[derive(Clone)]
pub struct ServingKernel {
    home: PathBuf,
    records: MachineRecords,
    machine_id: String,
    kernel_id: String,
}

struct Served {
    id: String,
    install: Install,
}

/// An update this kernel started and runs to its end.
pub struct Update {
    install_id: String,
    component: ComponentId,
    installer: Installer,
    applying: Applying,
}

impl Update {
    pub fn is_chariox_setup(&self) -> bool {
        matches!(self.installer, Installer::CharioxSetup(_))
    }

    pub fn target_version(&self) -> &str {
        &self.applying.version
    }
}

/// An update older than this ended without its kernel recording it: the kernel stopped while
/// its installer ran, which the time limit has ended since.
const APPLY_EXPIRY_MS: u64 = apply::TIME_LIMIT.as_millis() as u64 + 60_000;

impl ServingKernel {
    pub fn new(home: &Path, machine_id: &str, kernel_id: &str) -> Self {
        Self {
            home: home.to_path_buf(),
            records: MachineRecords::new(home),
            machine_id: machine_id.to_string(),
            kernel_id: kernel_id.to_string(),
        }
    }

    /// Inside a protected slice the records belong into its private folder.
    pub fn in_slice(mut self, private_root: &Path) -> Self {
        self.records = MachineRecords::in_slice(private_root);
        self
    }

    /// Removes the records a kernel before this one kept in the home of a protected slice. The
    /// next check writes new ones; a release that was skipped is offered once more.
    pub fn remove_records_in_slice_home(&self) -> Result<(), DaemonError> {
        let in_home = MachineRecords::new(&self.home);
        if self.records.dir() == in_home.dir() {
            return Ok(());
        }
        in_home.remove()
    }

    pub fn records_dir(&self) -> PathBuf {
        self.records.dir()
    }

    pub fn records_file_name() -> &'static str {
        machine_records::RECORDS_FILE_NAME
    }

    pub fn list(&self) -> Result<Outcome, DaemonError> {
        let installs = self.installs();
        let (records, changed) = self
            .records
            .update(|records| self.serve(records, &installs))?;
        Ok(self.outcome(&installs, &records, changed))
    }

    /// Skips the release the person saw. A newer one shows again; a stale `expected` changes nothing.
    pub fn skip(&self, install_id: &str, expected: &str) -> Result<Outcome, DaemonError> {
        let installs = self.installs();
        let served = served(&installs, install_id)?;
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

    /// Starts installing the release the person saw with the installer that owns the install.
    /// Answers the current state unchanged, starting nothing, while an update of the install runs
    /// on any kernel of this machine, when `expected` is no longer the offered release, or when
    /// only the person can install it.
    pub fn apply(
        &self,
        install_id: &str,
        expected: &str,
    ) -> Result<(Outcome, Option<Update>), DaemonError> {
        let installs = self.installs();
        let Some(served) = installs.iter().find(|served| served.id == install_id) else {
            let (records, changed) = self
                .records
                .update(|records| self.serve(records, &installs))?;
            if records.get(install_id).is_some_and(|record| {
                record.applying.is_some() && record.serving_kernel_ids.contains(&self.kernel_id)
            }) {
                return Ok((self.outcome(&installs, &records, changed), None));
            }
            return Err(not_served(install_id));
        };
        let mut update = None;
        let (records, changed) = self.records.update(|records| {
            self.serve(records, &installs);
            let Some(record) = records.get_mut(install_id) else {
                return;
            };
            if record.applying.is_some()
                || offered_release(&served.install, record).as_deref() != Some(expected)
            {
                return;
            }
            let UpdatePath::Kernel(installer) = served.install.update_path(expected) else {
                return;
            };
            let applying = Applying {
                version: expected.to_string(),
                kernel_id: self.kernel_id.clone(),
                started_at_ms: crate::session::unix_epoch_ms(),
            };
            record.applying = Some(applying.clone());
            record.failure = None;
            update = Some(Update {
                install_id: install_id.to_string(),
                component: served.install.component,
                installer,
                applying,
            });
        })?;
        Ok((self.outcome(&installs, &records, changed), update))
    }

    /// Runs an update's installer to its end, then reads from the install's files whether it
    /// holds the release now. Processes already running keep the files they started from.
    pub fn finish(&self, update: Update) -> Result<Outcome, DaemonError> {
        let Update {
            install_id,
            component,
            installer,
            applying,
        } = update;
        let run = apply::run(component, &installer, &applying.version, &self.home);
        let installs = self.installs();
        let installed = installs
            .iter()
            .find(|served| served.id == install_id)
            .and_then(|served| served.install.installed_version.as_deref());
        let failure = apply::failure(component, &applying.version, run, installed);
        let (records, changed) = self.records.update(|records| {
            self.serve(records, &installs);
            if let Some(record) = records.get_mut(&install_id) {
                if record.applying.as_ref() == Some(&applying) {
                    record.applying = None;
                    record.failure = failure;
                }
            }
        })?;
        Ok(self.outcome(&installs, &records, changed))
    }

    /// Stages and activates a signed Chariox Setup update on disk. On failure, records the
    /// failure sentence and clears `applying` so clients see `failed` immediately.
    pub fn stage_chariox(
        &self,
        update: &Update,
        registries: &Registries,
    ) -> Result<Result<ActivatedCharioxUpdate, Outcome>, DaemonError> {
        let Installer::CharioxSetup(setup) = &update.installer else {
            return Err(DaemonError::MachineRequest {
                code: "invalid_chariox_update".into(),
                message: "expected a Chariox Setup update".into(),
            });
        };
        match chariox::stage_and_activate(
            registries.chariox_feed_url(),
            setup,
            &update.applying.version,
        ) {
            Ok(activated) => Ok(Ok(activated)),
            Err(reason) => {
                crate::logging::warn_with_fields(
                    "daemon.provider_updates",
                    "Chariox update staging failed",
                    serde_json::json!({
                        "version": update.applying.version,
                        "error": reason,
                    }),
                );
                let message = format!(
                    "The update to {} could not be verified or installed: {reason}.",
                    update.applying.version
                );
                Ok(Err(self.record_chariox_failure(update, message)?))
            }
        }
    }

    /// Rolls back a staged Chariox update when hot reload is refused and records the failure.
    pub fn rollback_chariox(
        &self,
        update: &Update,
        activated: &ActivatedCharioxUpdate,
        reason: &str,
    ) -> Result<Outcome, DaemonError> {
        if let Err(rollback_err) = chariox::rollback(activated) {
            crate::logging::error_with_fields(
                "daemon.provider_updates",
                "Chariox update rollback failed after hot reload refusal",
                serde_json::json!({
                    "version": update.applying.version,
                    "reload_error": reason,
                    "rollback_error": rollback_err,
                }),
            );
        }
        let message = format!(
            "The update to {} could not restart Chariox: {reason}.",
            update.applying.version
        );
        self.record_chariox_failure(update, message)
    }

    fn record_chariox_failure(
        &self,
        update: &Update,
        message: String,
    ) -> Result<Outcome, DaemonError> {
        let installs = self.installs();
        let (records, changed) = self.records.update(|records| {
            self.serve(records, &installs);
            if let Some(record) = records.get_mut(&update.install_id) {
                if record.applying.as_ref() == Some(&update.applying) {
                    record.applying = None;
                    record.failure = Some(message);
                }
            }
        })?;
        Ok(self.outcome(&installs, &records, changed))
    }

    /// Reads the newest release of each install no kernel of this machine checked within
    /// `min_age_ms`. A failed read keeps the last answer and its time.
    pub fn check(&self, registries: &Registries, min_age_ms: u64) -> Result<Outcome, DaemonError> {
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
        let managed = crate::provider::managed_provider_isolation_required();
        install::COMPONENTS
            .into_iter()
            .filter(|component| *component == ComponentId::Chariox || !managed)
            .filter_map(install::launched_install)
            .map(|install| Served {
                id: self.install_id(&install),
                install,
            })
            .collect()
    }

    /// Stable for one install on one machine, and no path: the root stays on the machine. Each
    /// kernel is its own row, since kernels sharing an executable may run different versions of it.
    fn install_id(&self, install: &Install) -> String {
        let identity = match install.component {
            ComponentId::Chariox => format!("chariox-kernel:{}", self.kernel_id).into_bytes(),
            _ => install.root.as_os_str().as_encoded_bytes().to_vec(),
        };
        let mut digest = Sha256::new();
        digest.update(b"chariox-provider-install/v1\n");
        digest.update(self.machine_id.as_bytes());
        digest.update(b"\n");
        digest.update(&identity);
        let hex = digest
            .finalize()
            .iter()
            .take(16)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        format!("install-{hex}")
    }

    /// Joins this kernel to the installs it launches from. It launches one install per
    /// provider, so it leaves any install it no longer launches from. An update whose kernel
    /// stopped before recording its end is settled from the install's files.
    fn serve(&self, records: &mut Records, installs: &[Served]) {
        let now_ms = crate::session::unix_epoch_ms();
        for served in installs {
            let record = records
                .entry(served.id.clone())
                .or_insert_with(|| InstallRecord::new(served.install.component));
            if record.installed_version != served.install.installed_version {
                record.failure = None;
            }
            record.install_method = Some(served.install.ownership.method());
            record
                .installed_version
                .clone_from(&served.install.installed_version);
            record.serving_kernel_ids.insert(self.kernel_id.clone());
        }
        for record in records.values_mut() {
            // Once the running install already holds the target (or newer) version—for example
            // right after an in-place Chariox hot reload—settle `applying` immediately.
            let settled_installed = record
                .applying
                .as_ref()
                .zip(record.installed_version.as_deref())
                .is_some_and(|(applying, installed)| {
                    installed == applying.version || newer(installed, &applying.version)
                });
            if settled_installed {
                record.applying = None;
                record.failure = None;
                continue;
            }
            let Some(applying) = record.applying.take_if(|applying| {
                now_ms.saturating_sub(applying.started_at_ms) > APPLY_EXPIRY_MS
            }) else {
                continue;
            };
            record.failure = apply::failure(
                record.component_id,
                &applying.version,
                apply::Run::Ended,
                record.installed_version.as_deref(),
            );
        }
        for (install_id, record) in records.iter_mut() {
            // Row 1519: while an installer (e.g. npm) swaps the provider folder on disk,
            // `launched_install` temporarily misses it. Keep this kernel attached while an
            // active (non-expired) update is running so the provider stays listed as Applying.
            if !installs.iter().any(|served| &served.id == install_id) && record.applying.is_none()
            {
                record.serving_kernel_ids.remove(&self.kernel_id);
            }
        }
        records.retain(|_, record| !record.serving_kernel_ids.is_empty());
    }

    fn outcome(&self, installs: &[Served], records: &Records, _changed: bool) -> Outcome {
        let mut entries: Vec<ComponentUpdateEntry> = installs
            .iter()
            .filter_map(|served| {
                let record = records.get(&served.id)?;
                Some(self.entry(served, record))
            })
            .collect();
        for (install_id, record) in records {
            if installs.iter().any(|served| &served.id == install_id)
                || !record.serving_kernel_ids.contains(&self.kernel_id)
            {
                continue;
            }
            if let Some(applying) = record.applying.as_ref() {
                entries.push(self.applying_entry(install_id, record, applying));
            }
        }
        entries.sort_by_key(|entry| {
            install::COMPONENTS
                .iter()
                .position(|component| *component == entry.component_id)
                .unwrap_or(install::COMPONENTS.len())
        });
        Outcome {
            entries,
            #[cfg(any(test, feature = "test-support"))]
            changed: _changed,
        }
    }

    fn applying_entry(
        &self,
        install_id: &str,
        record: &InstallRecord,
        applying: &Applying,
    ) -> ComponentUpdateEntry {
        ComponentUpdateEntry {
            install_id: install_id.to_string(),
            machine_id: self.machine_id.clone(),
            component_id: record.component_id,
            serving_kernel_ids: record.serving_kernel_ids.iter().cloned().collect(),
            installed_version: record.installed_version.clone(),
            available_version: Some(applying.version.clone()),
            install_method: record.install_method.unwrap_or(InstallMethod::Unknown),
            status: ComponentUpdateStatus::Applying,
            manual_instruction: None,
            failure: None,
            last_checked_at_ms: record.last_checked_at_ms,
            revision: record.revision,
        }
    }

    fn entry(&self, served: &Served, record: &InstallRecord) -> ComponentUpdateEntry {
        let (status, available_version, manual_instruction, failure) =
            match (&record.applying, offered_release(&served.install, record)) {
                (Some(applying), _) => (
                    ComponentUpdateStatus::Applying,
                    Some(applying.version.clone()),
                    None,
                    None,
                ),
                (None, None) => (ComponentUpdateStatus::Current, None, None, None),
                (None, Some(offered)) => {
                    match (served.install.update_path(&offered), &record.failure) {
                        (UpdatePath::Person(instruction), _) => (
                            ComponentUpdateStatus::Manual,
                            Some(offered),
                            instruction,
                            None,
                        ),
                        (UpdatePath::Kernel(_), Some(failure)) => (
                            ComponentUpdateStatus::Failed,
                            Some(offered),
                            None,
                            Some(failure.clone()),
                        ),
                        (UpdatePath::Kernel(_), None) => {
                            (ComponentUpdateStatus::Available, Some(offered), None, None)
                        }
                    }
                }
            };
        ComponentUpdateEntry {
            install_id: served.id.clone(),
            machine_id: self.machine_id.clone(),
            component_id: served.install.component,
            serving_kernel_ids: record.serving_kernel_ids.iter().cloned().collect(),
            installed_version: served.install.installed_version.clone(),
            available_version,
            install_method: served.install.ownership.method(),
            status,
            manual_instruction,
            failure,
            last_checked_at_ms: record.last_checked_at_ms,
            revision: record.revision,
        }
    }
}

fn not_served(install_id: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: "component_install_not_served".into(),
        message: format!(
            "this kernel launches nothing from install `{install_id}`; list component updates again and use a listed install"
        ),
    }
}

fn served<'a>(installs: &'a [Served], install_id: &str) -> Result<&'a Served, DaemonError> {
    installs
        .iter()
        .find(|served| served.id == install_id)
        .ok_or_else(|| not_served(install_id))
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

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum EndingPart {
    Number(u64),
    Text(String),
}

/// Ranks `0.1.0-staging.16` < `0.1.1-staging.1` < `0.1.1`; none for an unreadable version. The
/// middle part says whether the version has no ending, because such a release ends its series.
fn rank(version: &str) -> Option<(Vec<u64>, bool, Vec<EndingPart>)> {
    let (numbers, ending) = match version.split_once('-') {
        Some((numbers, ending)) => (numbers, Some(ending)),
        None => (version, None),
    };
    let numbers = numbers
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<Vec<_>>>()?;
    let ending_parts = ending
        .into_iter()
        .flat_map(|ending| ending.split('.'))
        .map(|part| {
            let readable = !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
            readable.then(|| match part.parse() {
                Ok(number) => EndingPart::Number(number),
                Err(_) => EndingPart::Text(part.to_string()),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some((numbers, ending.is_none(), ending_parts))
}

/// A version with an ending is newer only than another one with an ending (row 2317): who runs a
/// plain release is never offered a pre-release. An unreadable version is never newer.
fn newer(candidate: &str, installed: &str) -> bool {
    match (rank(candidate), rank(installed)) {
        (Some(candidate), Some(installed)) => {
            (candidate.1 || !installed.1) && candidate > installed
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
