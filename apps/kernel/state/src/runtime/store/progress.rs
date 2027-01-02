// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What this kernel knows about its running Store installs: the bytes that arrived and the step
//! each install reached. Every number here was measured; a size nobody told the kernel stays unknown.
//!
//! The list lives in memory. Until the package is handed to the App install service it is the only
//! record of the install; from then on the durable install operation decides the step.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::durable_state::app_installation_operations::{
    new_rights_of, InstallOperationError, InstallPhase,
};
use crate::durable_state::DurableKernelStateStore;
use crate::local::{StoreInstallProgress, StoreInstallStep};

/// An ended install stays readable this long, so a page that followed it learns how it ended.
const KEEP_ENDED: Duration = Duration::from_secs(300);
const MAX_INSTALLS_PER_OWNER: usize = 64;

#[derive(Clone, Default)]
pub struct StoreInstalls(Arc<Mutex<Installs>>);

#[derive(Default)]
struct Installs {
    next_run: u64,
    entries: Vec<Entry>,
}

struct Entry {
    run: u64,
    owner: String,
    progress: StoreInstallProgress,
    /// The App install service has the package; its durable operation holds the step.
    handed_over: bool,
    ended: Option<Instant>,
}

impl StoreInstalls {
    fn lock(&self) -> MutexGuard<'_, Installs> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts following one install. A new attempt for the same App replaces the owner's ended ones.
    pub fn begin(
        &self,
        owner: &str,
        app_id: &str,
        version: &str,
        request_id: &str,
    ) -> StoreInstallRun {
        let mut installs = self.lock();
        installs.entries.retain(|entry| {
            entry.owner != owner
                || (entry.progress.request_id != request_id
                    && (entry.ended.is_none() || entry.progress.app_id != app_id))
        });
        let of_owner = installs
            .entries
            .iter()
            .filter(|entry| entry.owner == owner)
            .count();
        if of_owner >= MAX_INSTALLS_PER_OWNER {
            if let Some(oldest) = installs
                .entries
                .iter()
                .position(|entry| entry.owner == owner)
            {
                installs.entries.remove(oldest);
            }
        }
        installs.next_run += 1;
        let run = installs.next_run;
        installs.entries.push(Entry {
            run,
            owner: owner.into(),
            progress: StoreInstallProgress {
                app_id: app_id.into(),
                version: version.into(),
                request_id: request_id.into(),
                step: StoreInstallStep::Downloading,
                received_bytes: 0,
                total_bytes: None,
                failure: None,
                new_rights: Vec::new(),
            },
            handed_over: false,
            ended: None,
        });
        StoreInstallRun {
            installs: self.clone(),
            run,
            settled: false,
        }
    }

    /// The owner's installs, oldest first. Reads the durable operation of each install the App
    /// install service has; call it off the async threads.
    pub fn read(&self, store: &DurableKernelStateStore, owner: &str) -> Vec<StoreInstallProgress> {
        let waiting: Vec<(u64, String)> = self
            .lock()
            .entries
            .iter()
            .filter(|entry| entry.owner == owner && entry.handed_over && entry.ended.is_none())
            .map(|entry| (entry.run, entry.progress.request_id.clone()))
            .collect();
        for (run, request_id) in waiting {
            match store.first_app_install_status(owner, &request_id) {
                Ok(operation) => self.update(run, |entry| {
                    // The owner was asked: until they answer the update waits, and their
                    // "Not now" is no failed update.
                    let asked = operation.interaction_id.is_some();
                    let declined = operation.failure.is_none();
                    entry.progress.new_rights = operation
                        .review
                        .as_ref()
                        .map(new_rights_of)
                        .unwrap_or_default();
                    entry.progress.step = match operation.phase {
                        InstallPhase::Preparing => StoreInstallStep::Preparing,
                        InstallPhase::AwaitingApproval if operation.approved => {
                            StoreInstallStep::Queued
                        }
                        InstallPhase::AwaitingApproval
                            if operation.input.as_ref().is_some_and(|input| {
                                input.source
                                    == chariox_app_runtime::installation::channel::AcquisitionSource::Library
                                    && input.deployment.is_none()
                                    && !asked
                            }) =>
                        {
                            StoreInstallStep::Preparing
                        }
                        InstallPhase::AwaitingApproval => StoreInstallStep::AwaitingApproval,
                        InstallPhase::Starting => StoreInstallStep::Starting,
                        InstallPhase::Committed => StoreInstallStep::Installed,
                        InstallPhase::Cancelled
                            if !declined
                                && super::auto_update::is_auto_update_request_id(
                                    &entry.progress.request_id,
                                ) =>
                        {
                            StoreInstallStep::Failed
                        }
                        InstallPhase::Cancelled => StoreInstallStep::Cancelled,
                        InstallPhase::Failed => StoreInstallStep::Failed,
                    };
                    entry.progress.failure = operation.failure;
                    if matches!(
                        entry.progress.step,
                        StoreInstallStep::Installed
                            | StoreInstallStep::Cancelled
                            | StoreInstallStep::Failed
                    ) {
                        entry.ended = Some(Instant::now());
                    }
                }),
                Err(InstallOperationError::NotFound) => {
                    self.lock().entries.retain(|entry| entry.run != run);
                }
                // The store is busy: the last known step stands until the next read.
                Err(_) => {}
            }
        }
        // A question outlives the kernel that asked it, and so does "Not now": the page can name the
        // new rights where Update is pressed.
        let questions = store.app_update_questions(owner).unwrap_or_default();
        let needs_installed_check = !questions.is_empty() || {
            let installs = self.lock();
            installs.entries.iter().any(|entry| {
                entry.owner == owner
                    && matches!(
                        entry.progress.step,
                        StoreInstallStep::Failed | StoreInstallStep::Cancelled
                    )
                    && super::auto_update::is_auto_update_request_id(&entry.progress.request_id)
            })
        };
        let (active_versions, active_versions_complete) = if needs_installed_check {
            let mut versions = std::collections::BTreeMap::new();
            let mut complete = true;
            let mut cursor: Option<String> = None;
            loop {
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                let page =
                    store.list_app_installations_without_copies(owner, cursor.as_deref(), 100);
                #[cfg(not(any(
                    target_os = "macos",
                    all(target_os = "linux", target_env = "gnu")
                )))]
                let page = store.list_app_installations(owner, cursor.as_deref(), 100);
                let Ok(page) = page else {
                    complete = false;
                    break;
                };
                for inst in page.installations {
                    if inst.channel
                        == chariox_app_runtime::installation::channel::InstallationChannel::Release
                    {
                        if let Some(active) = inst.active {
                            versions.insert(inst.app_id, active.release.version);
                        }
                    }
                }
                match page.next_cursor {
                    Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                    _ => break,
                }
            }
            (versions, complete)
        } else {
            (std::collections::BTreeMap::new(), false)
        };
        let mut installs = self.lock();
        installs.entries.retain(|entry| {
            if entry.owner == owner
                && matches!(
                    entry.progress.step,
                    StoreInstallStep::Failed | StoreInstallStep::Cancelled
                )
                && super::auto_update::is_auto_update_request_id(&entry.progress.request_id)
            {
                if !active_versions_complete {
                    return true;
                }
                // Keep a failed auto-update readable until the App is uninstalled or updated
                // to at least that version (or a new attempt replaces it via `begin`).
                return active_versions
                    .get(&entry.progress.app_id)
                    .is_some_and(|active_version| {
                        super::auto_update::is_newer_semver(&entry.progress.version, active_version)
                    });
            }
            entry.ended.is_none_or(|at| at.elapsed() < KEEP_ENDED)
        });
        let mut listed: Vec<StoreInstallProgress> = installs
            .entries
            .iter()
            .filter(|entry| entry.owner == owner)
            .map(|entry| entry.progress.clone())
            .collect();
        drop(installs);
        for question in questions.into_iter().rev() {
            let known = listed
                .iter()
                .any(|install| install.app_id == question.app_id);
            let still_new = active_versions.get(&question.app_id).is_some_and(|active| {
                super::auto_update::is_newer_semver(&question.version, active)
            });
            if !known && still_new {
                listed.push(StoreInstallProgress {
                    app_id: question.app_id,
                    version: question.version,
                    request_id: question.request_id,
                    step: if question.open {
                        StoreInstallStep::AwaitingApproval
                    } else {
                        StoreInstallStep::Cancelled
                    },
                    received_bytes: 0,
                    total_bytes: None,
                    failure: None,
                    new_rights: question.new_rights,
                });
            }
        }
        listed
    }

    fn update(&self, run: u64, change: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self
            .lock()
            .entries
            .iter_mut()
            .find(|entry| entry.run == run)
        {
            change(entry);
        }
    }
}

/// The running install's own handle. Dropped without a result, the install counts as failed.
pub struct StoreInstallRun {
    installs: StoreInstalls,
    run: u64,
    settled: bool,
}

impl StoreInstallRun {
    /// What the download calls with the bytes that are here; `total` is the package's signed length.
    /// Until the Store answers nothing calls it, and the size stays unknown to the reader.
    pub fn meter(&self, total: u64) -> impl Fn(u64) + Send + 'static {
        let (installs, run) = (self.installs.clone(), self.run);
        move |received| {
            installs.update(run, |entry| {
                entry.progress.received_bytes = received;
                entry.progress.total_bytes = Some(total);
            });
        }
    }

    pub fn checking(&self) {
        self.installs.update(self.run, |entry| {
            entry.progress.step = StoreInstallStep::Checking;
        });
    }

    pub fn handed_over(mut self) {
        self.settled = true;
        self.installs.update(self.run, |entry| {
            entry.progress.step = StoreInstallStep::Preparing;
            entry.handed_over = true;
        });
    }

    pub fn failed(mut self, code: &str) {
        self.settled = true;
        self.fail(code);
    }

    /// Quietly removes a transient progress entry (for example when an automatic update defers
    /// mid-flight or discards a stale candidate before handing over to the install service).
    pub fn discard(mut self) {
        self.settled = true;
        self.installs
            .lock()
            .entries
            .retain(|entry| entry.run != self.run);
    }

    fn fail(&self, code: &str) {
        self.installs.update(self.run, |entry| {
            entry.progress.step = StoreInstallStep::Failed;
            entry.progress.failure = Some(code.into());
            entry.ended = Some(Instant::now());
        });
    }
}

impl Drop for StoreInstallRun {
    fn drop(&mut self) {
        if !self.settled {
            self.fail("store_install_failed");
        }
    }
}

#[cfg(test)]
mod tests;
