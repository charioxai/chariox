// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What this kernel knows about its running Store installs: the bytes that arrived and the step
//! each install reached. Every number here was measured; a size nobody told the kernel stays unknown.
//!
//! The list lives in memory. Until the package is handed to the App install service it is the only
//! record of the install; from then on the durable install operation decides the step.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::durable_state::app_installation_operations::{InstallOperationError, InstallPhase};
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
                            }) =>
                        {
                            StoreInstallStep::Preparing
                        }
                        InstallPhase::AwaitingApproval => StoreInstallStep::AwaitingApproval,
                        InstallPhase::Starting => StoreInstallStep::Starting,
                        InstallPhase::Committed => StoreInstallStep::Installed,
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
        let mut installs = self.lock();
        installs
            .entries
            .retain(|entry| entry.ended.is_none_or(|at| at.elapsed() < KEEP_ENDED));
        installs
            .entries
            .iter()
            .filter(|entry| entry.owner == owner)
            .map(|entry| entry.progress.clone())
            .collect()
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
