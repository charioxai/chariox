// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! File transfers between machines as kernel-owned jobs. The kernel that is to hold the copy runs
//! the job: it reads the source slice by slice (from this machine or over the relay), stages the
//! copy beside its destination and publishes it only when it is whole and its digest matches.
//! The job outlives whoever asked for it, and a restart of the kernel: its record is kept on disk,
//! its state stays readable after it ends, and a job the kernel stopped under continues from the
//! bytes it had staged.
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use super::records::{read_records, Pending, Record, Recorder};
use super::staging::Stage;
use super::{FileSource, Machine};
use crate::agent_file_copy::{
    patiently, pull, CancelToken, Control, Copied, CopyOptions, LinkError, RemoteSource, CANCELED,
    UNREACHABLE_ADVICE,
};
use crate::local::{
    FileTransferConflict, FileTransferEndpoint, FileTransferJob, FileTransferState,
    KernelDirectoryEntry, KernelFileKind, StartFileTransferRequest,
};

/// Files of a folder copied at once.
const FILES_IN_FLIGHT: usize = 4;
/// Finished jobs the kernel remembers.
const FINISHED_KEPT: usize = 64;
/// How long a copy waits for a link that dropped before it gives up (and can be resumed).
fn link_window() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return Duration::from_secs(3);
    }
    Duration::from_secs(15 * 60)
}
/// How often the record of a running job is written.
fn save_every() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return Duration::from_millis(100);
    }
    Duration::from_secs(1)
}
/// The hidden names a transfer stages under, beside its destination.
const STAGING_PREFIX: &str = ".chariox-copy-";

struct Entry {
    job: Arc<Mutex<FileTransferJob>>,
    request: StartFileTransferRequest,
    cancel: tokio::sync::watch::Sender<bool>,
    token: CancelToken,
}

/// A job a kernel stopped under, which the next life of the kernel continues.
pub struct Interrupted {
    pub job_id: String,
    pub request: StartFileTransferRequest,
}

#[derive(Default)]
pub struct TransferJobs {
    entries: Mutex<VecDeque<Entry>>,
    /// The writer of the records, once the kernel has opened their folder.
    store: Arc<OnceLock<Recorder>>,
    /// The destinations transfers are writing to, so no two write to one.
    reserved: Arc<Mutex<BTreeSet<PathBuf>>>,
    /// Running transfers remain owned until shutdown has stopped them.
    runs: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    #[cfg(any(test, feature = "test-support"))]
    startup_records: Mutex<Vec<Pending>>,
}

impl TransferJobs {
    /// Opens the folder the jobs are kept in: the jobs of an earlier life of the kernel are listed
    /// again, and those it stopped under are returned to be resumed. A job whose source was being
    /// deleted ends as failed, since repeating its deletes blindly could remove what was not copied.
    pub fn attach(self: &Arc<Self>, dir: PathBuf) -> Vec<Interrupted> {
        let recorder = self
            .store
            .get_or_init(|| Recorder::open(dir.clone()))
            .clone();
        let mut records = read_records(&dir);
        records.sort_by_key(|record| record.job.started_ms);
        let mut interrupted = Vec::new();
        let mut entries = self.entries.lock().expect("transfer jobs");
        for mut record in records {
            let known = |entries: &VecDeque<Entry>| {
                entries
                    .iter()
                    .any(|entry| entry.job.lock().expect("job state").job_id == record.job.job_id)
            };
            if known(&entries) {
                continue;
            }
            if record.job.state == FileTransferState::Finishing {
                record.job.state = FileTransferState::Failed;
                record.job.current = None;
                record.job.finished_ms = Some(crate::session::unix_epoch_ms());
                record.job.error = Some(format!(
                    "The copy is complete and verified, but the kernel restarted while `{}` was being deleted from the source, so it may be partly deleted. Check it and delete what is left yourself",
                    record.job.source.path
                ));
            } else if !record.job.state.is_finished() {
                interrupted.push(Interrupted {
                    job_id: record.job.job_id.clone(),
                    request: record.request.clone(),
                });
            }
            let (cancel, token) = CancelToken::new();
            entries.push_back(Entry {
                job: Arc::new(Mutex::new(record.job)),
                request: record.request,
                cancel,
                token,
            });
        }
        // What ran before the folder was opened is written down too.
        let removed = trim(&mut entries);
        for entry in entries.iter() {
            let recorded = entry.save(&recorder);
            #[cfg(any(test, feature = "test-support"))]
            if crate::is_test_harness() {
                self.startup_records
                    .lock()
                    .expect("startup records")
                    .push(recorded);
                continue;
            }
            drop(recorded);
        }
        recorder.forget(removed);
        interrupted
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn startup_recorded(&self) -> Result<(), String> {
        let writes = std::mem::take(&mut *self.startup_records.lock().expect("startup records"));
        for write in writes {
            write.recorded().await?;
        }
        Ok(())
    }

    /// Continues a job the kernel stopped under, from what it had staged.
    pub fn resume(
        self: &Arc<Self>,
        interrupted: &Interrupted,
        source: FileSource,
        machine: Machine,
    ) {
        let entries = self.entries.lock().expect("transfer jobs");
        let Some(entry) = entries
            .iter()
            .find(|entry| entry.job.lock().expect("job state").job_id == interrupted.job_id)
        else {
            return;
        };
        {
            let mut job = entry.job.lock().expect("job state");
            if job.state.is_finished() {
                return;
            }
            // The run counts everything again, the staged bytes included.
            job.state = FileTransferState::Scanning;
            job.bytes_done = 0;
            job.files_done = 0;
            job.skipped = 0;
            job.current = None;
        }
        self.spawn_run(entry, source, machine);
    }

    /// Ends a job the kernel could not continue, with the reason.
    pub fn fail(&self, job_id: &str, reason: String) {
        let entries = self.entries.lock().expect("transfer jobs");
        let Some(entry) = entries
            .iter()
            .find(|entry| entry.job.lock().expect("job state").job_id == job_id)
        else {
            return;
        };
        let mut job = entry.job.lock().expect("job state");
        if job.state.is_finished() {
            return;
        }
        job.state = FileTransferState::Failed;
        job.current = None;
        job.finished_ms = Some(crate::session::unix_epoch_ms());
        job.error = Some(reason);
        if let Some(recorder) = self.store.get() {
            drop(recorder.save(Record {
                job: job.clone(),
                request: entry.request.clone(),
            }));
        }
    }

    /// Starts the transfer and answers how it stands; the work goes on after the caller is gone.
    pub fn start(
        self: &Arc<Self>,
        request: StartFileTransferRequest,
        source: FileSource,
        machine: Machine,
    ) -> FileTransferJob {
        let (cancel, token) = CancelToken::new();
        let job = Arc::new(Mutex::new(FileTransferJob {
            job_id: format!("transfer-{:016x}", rand::random::<u64>()),
            state: FileTransferState::Scanning,
            source: request.source.clone(),
            destination: String::new(),
            delete_source: request.delete_source,
            bytes_done: 0,
            bytes_total: 0,
            files_done: 0,
            files_total: 0,
            skipped: 0,
            current: None,
            sha256: None,
            error: None,
            started_ms: crate::session::unix_epoch_ms(),
            finished_ms: None,
        }));
        let first = job.lock().expect("job state").clone();
        let mut entries = self.entries.lock().expect("transfer jobs");
        entries.push_back(Entry {
            job,
            request,
            cancel,
            token,
        });
        let removed = trim(&mut entries);
        let entry = entries.back().expect("the job just added");
        if let Some(recorder) = self.store.get() {
            recorder.forget(removed);
            drop(entry.save(recorder));
        }
        self.spawn_run(entry, source, machine);
        first
    }

    fn spawn_run(&self, entry: &Entry, source: FileSource, machine: Machine) {
        let (job, request, token) = (
            entry.job.clone(),
            entry.request.clone(),
            entry.token.clone(),
        );
        let (store, reserved) = (self.store.clone(), self.reserved.clone());
        let run = tokio::spawn(async move {
            let run = Run {
                job: job.clone(),
                request: request.clone(),
                token,
                source,
                machine,
                reserved,
                store: store.clone(),
            };
            let outcome = {
                let work = run.transfer(&request);
                tokio::pin!(work);
                let mut tick = tokio::time::interval(save_every());
                let mut saved: Option<FileTransferJob> = None;
                loop {
                    tokio::select! {
                        outcome = &mut work => break outcome,
                        _ = tick.tick() => {
                            let now = job.lock().expect("job state");
                            if saved.as_ref() != Some(&*now) {
                                if let Some(recorder) = store.get() {
                                    drop(recorder.save(Record { job: now.clone(), request: request.clone() }));
                                }
                                saved = Some(now.clone());
                            }
                        }
                    }
                }
            };
            let (mut outcome, recorded) = {
                let current = job.lock().expect("job state");
                let mut snapshot = current.clone();
                let job = &mut snapshot;
                job.current = None;
                job.finished_ms = Some(crate::session::unix_epoch_ms());
                match outcome {
                    Ok(()) => job.state = FileTransferState::Done,
                    Err(reason) if reason == CANCELED => {
                        job.state = FileTransferState::Canceled;
                        job.error = Some(reason);
                    }
                    Err(reason) => {
                        job.state = FileTransferState::Failed;
                        job.error = Some(reason);
                    }
                }
                let recorded = store.get().map(|recorder| {
                    recorder.save(Record {
                        job: job.clone(),
                        request: request.clone(),
                    })
                });
                (snapshot, recorded)
            };
            if let Some(recorded) = recorded {
                if let Err(reason) = recorded.recorded().await {
                    outcome.state = FileTransferState::Failed;
                    outcome.error = Some(format!("The transfer outcome could not be recorded ({reason}); check the destination before retrying"));
                }
            }
            // A caller may restart the kernel immediately after seeing Done.
            // Keep the running snapshot visible until its outcome is durable.
            *job.lock().expect("job state") = outcome;
        });
        let mut runs = self.runs.lock().expect("running transfers");
        runs.retain(|run| !run.is_finished());
        runs.push(run);
    }

    /// Stop before another slice or delete starts; keep staged bytes and the
    /// last running snapshot so a restart can continue the same transfer.
    pub async fn shutdown(&self) -> Result<(), String> {
        let runs = std::mem::take(&mut *self.runs.lock().expect("running transfers"));
        for run in &runs {
            run.abort();
        }
        for run in runs {
            let _ = run.await;
        }
        if let Some(recorder) = self.store.get() {
            recorder.flush().recorded().await?;
        }
        Ok(())
    }

    /// Crash injection cannot await the shutdown barrier from inside the run
    /// it is aborting (for example, midway through deleting a moved source).
    #[cfg(any(test, feature = "test-support"))]
    pub fn kill_runs(&self) {
        for run in self.runs.lock().expect("running transfers").drain(..) {
            run.abort();
        }
    }

    pub fn get(&self, job_id: &str) -> Option<FileTransferJob> {
        self.entries
            .lock()
            .expect("transfer jobs")
            .iter()
            .map(|entry| entry.job.lock().expect("job state").clone())
            .find(|job| job.job_id == job_id)
    }

    /// Newest first.
    pub fn list(&self) -> Vec<FileTransferJob> {
        self.entries
            .lock()
            .expect("transfer jobs")
            .iter()
            .rev()
            .map(|entry| entry.job.lock().expect("job state").clone())
            .collect()
    }

    /// Stops the transfer; the answer is how it stands now, which settles a moment later.
    pub fn cancel(&self, job_id: &str) -> Option<FileTransferJob> {
        let entries = self.entries.lock().expect("transfer jobs");
        let entry = entries
            .iter()
            .find(|entry| entry.job.lock().expect("job state").job_id == job_id)?;
        entry.cancel.send_replace(true);
        let job = entry.job.lock().expect("job state").clone();
        Some(job)
    }
}

/// One transfer being carried out.
struct Run {
    job: Arc<Mutex<FileTransferJob>>,
    request: StartFileTransferRequest,
    token: CancelToken,
    source: FileSource,
    machine: Machine,
    reserved: Arc<Mutex<BTreeSet<PathBuf>>>,
    store: Arc<OnceLock<Recorder>>,
}

/// A file or folder of the source tree, by path below the transferred item.
#[derive(Clone)]
struct Item {
    relative: String,
    size: u64,
    mode: u32,
}

impl Run {
    /// `request` on the source, repeated while the link is down, for as long as a copy would wait.
    async fn linked<T, F, Fut>(&self, request: F) -> Result<T, String>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = Result<T, LinkError>>,
    {
        let control = Control {
            cancel: self.token.clone(),
            link_window: Some(link_window()),
            ..Default::default()
        };
        patiently(&self.source.peer(), &control, request).await
    }

    /// Puts the deleting phase on record, and waits until it is on disk, before the first source
    /// file is deleted: a restart then knows a move that began deleting is not to be repeated.
    async fn begin_deleting(&self) -> Result<(), String> {
        let recorded = {
            let mut job = self.job.lock().expect("job state");
            job.state = FileTransferState::Finishing;
            job.current = None;
            self.store.get().map(|recorder| {
                recorder.save(Record {
                    job: job.clone(),
                    request: self.request.clone(),
                })
            })
        };
        match recorded {
            Some(recorded) => recorded.recorded().await.map_err(|reason| {
                format!("The copy is complete and verified, but the move could not be recorded ({reason}), so the source was not deleted. Delete it yourself")
            }),
            None => Ok(()),
        }
    }

    fn update(&self, change: impl FnOnce(&mut FileTransferJob)) {
        change(&mut self.job.lock().expect("job state"));
    }

    async fn transfer(&self, request: &StartFileTransferRequest) -> Result<(), String> {
        let source_path = request.source.path.clone();
        let stat = self.linked(|| self.source.stat(&source_path)).await?;
        if !stat.exists {
            return Err(format!(
                "`{source_path}` does not exist on the source machine"
            ));
        }
        let name = match &request.name {
            Some(name) => name.clone(),
            None => Path::new(&source_path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .ok_or_else(|| format!("`{source_path}` has no name; say which name to use"))?,
        };
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.starts_with(STAGING_PREFIX)
        {
            return Err(format!("`{name}` is not a name a file can have here"));
        }
        let folder = Machine::absolute(&request.destination_folder)?;
        self.machine.guard().check_write(&folder.join(&name))?;
        // A job continued after a restart lands where it had settled to land.
        let kept = self.job.lock().expect("job state").destination.clone();
        let settled = if kept.is_empty() {
            self.settle_name(&folder, &name, request.conflict)?
        } else {
            Some(
                self.reserve(Path::new(&kept))
                    .map_err(Refusal::into_message)?,
            )
        };
        let Some(destination) = settled else {
            self.update(|job| job.skipped += 1);
            return Ok(());
        };
        // Only the replace choice puts a copy over what is there.
        let replacing = request.conflict == FileTransferConflict::Replace
            && std::fs::symlink_metadata(&destination.path).is_ok();
        if replacing {
            self.machine.guard().check_replace(&destination.path)?;
            if matches!(self.source, FileSource::Local(_))
                && resolved(&Machine::absolute(&source_path)?) == destination.path
            {
                return Err(
                    "The destination is the source itself; choose another folder or name"
                        .to_owned(),
                );
            }
        }
        self.update(|job| job.destination = destination.path.display().to_string());
        match stat.kind {
            Some(KernelFileKind::File) => {
                self.transfer_file(
                    request,
                    &source_path,
                    &destination.path,
                    stat.size.unwrap_or(0),
                    stat.mode,
                    replacing,
                )
                .await
            }
            Some(KernelFileKind::Directory) => {
                self.transfer_folder(
                    request,
                    &source_path,
                    &destination.path,
                    stat.mode,
                    replacing,
                )
                .await
            }
            _ => Err(format!(
                "`{source_path}` is not a file or a folder; links and special files are not copied"
            )),
        }
    }

    /// Where the item lands under `conflict`, or `None` when the name is taken and is to be left.
    /// The name is held until the transfer ends, so no other transfer writes to it meanwhile.
    fn settle_name(
        &self,
        folder: &Path,
        name: &str,
        conflict: FileTransferConflict,
    ) -> Result<Option<Settled>, String> {
        let folder = resolved(folder);
        let wanted = folder.join(name);
        if std::fs::symlink_metadata(&wanted).is_err() {
            match self.reserve(&wanted) {
                Ok(held) => return Ok(Some(held)),
                // Another transfer is bringing that name: keep_both moves to the next free one.
                Err(Refusal::Name(_)) if conflict == FileTransferConflict::KeepBoth => {}
                Err(refusal) => return Err(refusal.into_message()),
            }
        }
        match conflict {
            FileTransferConflict::Fail => Err(format!(
                "`{}` already exists; choose replace, keep_both or skip",
                wanted.display()
            )),
            FileTransferConflict::Skip => Ok(None),
            FileTransferConflict::Replace => self
                .reserve(&wanted)
                .map(Some)
                .map_err(Refusal::into_message),
            FileTransferConflict::KeepBoth => {
                let path = Path::new(name);
                let stem = path.file_stem().map_or_else(
                    || name.to_owned(),
                    |stem| stem.to_string_lossy().into_owned(),
                );
                let extension = path
                    .extension()
                    .map(|extension| format!(".{}", extension.to_string_lossy()));
                for n in 2.. {
                    let candidate = folder.join(format!(
                        "{stem} ({n}){}",
                        extension.as_deref().unwrap_or("")
                    ));
                    if std::fs::symlink_metadata(&candidate).is_ok() {
                        continue;
                    }
                    match self.reserve(&candidate) {
                        Ok(held) => return Ok(Some(held)),
                        // Another name may be free; a folder another transfer is writing holds
                        // every name in it, so there is nothing to look for.
                        Err(Refusal::Name(_)) => {}
                        Err(refusal @ Refusal::Folder(_)) => return Err(refusal.into_message()),
                    }
                }
                unreachable!("the names are not exhausted")
            }
        }
    }

    /// Holds the place `path` names for this transfer, or says another transfer is writing there
    /// or in a folder around it. The place is found through the links of its folders, so two
    /// spellings of one place are one place.
    fn reserve(&self, path: &Path) -> Result<Settled, Refusal> {
        let path = match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => resolved(parent).join(name),
            _ => path.to_owned(),
        };
        let mut reserved = self.reserved.lock().expect("reserved destinations");
        if let Some(held) = reserved.iter().find(|held| path.starts_with(held)) {
            return Err(if *held == path {
                Refusal::Name(held.clone())
            } else {
                Refusal::Folder(held.clone())
            });
        }
        if let Some(held) = reserved.iter().find(|held| held.starts_with(&path)) {
            return Err(Refusal::Name(held.clone()));
        }
        reserved.insert(path.clone());
        Ok(Settled {
            path,
            reserved: self.reserved.clone(),
        })
    }

    fn control(&self, progress: Arc<dyn Fn(u64) + Send + Sync>) -> Control {
        Control {
            cancel: self.token.clone(),
            progress: Some(progress),
            link_window: Some(link_window()),
            resume: true,
        }
    }

    async fn transfer_file(
        &self,
        request: &StartFileTransferRequest,
        source_path: &str,
        destination: &Path,
        size: u64,
        mode: Option<u32>,
        replacing: bool,
    ) -> Result<(), String> {
        self.update(|job| {
            job.state = FileTransferState::Copying;
            job.bytes_total = size;
            job.files_total = 1;
            job.current = Some(source_path.to_owned());
        });
        let job = self.job.clone();
        let progress = Arc::new(move |landed: u64| {
            job.lock().expect("job state").bytes_done = landed;
        });
        let options = CopyOptions {
            overwrite: replacing,
            control: self.control(progress),
            ..Default::default()
        };
        let destination = destination.display().to_string();
        let copied = pull(
            &self.source,
            source_path,
            &self.machine,
            &destination,
            &options,
        )
        .await?;
        restore_mode(Path::new(&destination), mode)?;
        self.update(|job| {
            job.files_done = 1;
            job.bytes_done = copied.bytes;
            job.sha256 = Some(copied.sha256.clone());
        });
        if request.delete_source {
            self.begin_deleting().await?;
            self.linked(|| self.source.delete(source_path, Some(&copied.revision)))
                .await
                .map_err(|reason| delete_failed(source_path, &reason))?;
        }
        Ok(())
    }

    async fn transfer_folder(
        &self,
        request: &StartFileTransferRequest,
        source_path: &str,
        destination: &Path,
        root_mode: Option<u32>,
        replacing: bool,
    ) -> Result<(), String> {
        let (folders, files) = self.scan(source_path).await?;
        let stage = folder_stage(&request.source, destination);
        self.machine.guard().check_replace(&stage)?;
        let stage = Arc::new(
            tokio::task::spawn_blocking(move || Stage::open(stage))
                .await
                .map_err(|_| {
                    "The transfer stopped unexpectedly; nothing was published".to_owned()
                })??,
        );
        let outcome = self
            .copy_folder(
                request,
                &stage,
                destination,
                root_mode,
                replacing,
                &folders,
                &files,
            )
            .await;
        match &outcome {
            // A link that stayed down leaves the staged files, so the same transfer continues.
            Err(reason) if link_stayed_down(reason) => {}
            Err(_) => {
                let (stage, target) = (stage.clone(), destination.to_owned());
                let cleaned = tokio::task::spawn_blocking(move || clean_up(&stage, &target))
                    .await
                    .unwrap_or_else(|error| Err(error.to_string()));
                if let Err(error) = cleaned {
                    crate::logging::warn_with_fields(
                        "machine_files",
                        "the staging folder of a failed transfer stayed on the disk",
                        serde_json::json!({ "error": error }),
                    );
                }
            }
            Ok(()) => {}
        }
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn copy_folder(
        &self,
        request: &StartFileTransferRequest,
        stage: &Arc<Stage>,
        destination: &Path,
        root_mode: Option<u32>,
        replacing: bool,
        folders: &[Item],
        files: &[Item],
    ) -> Result<(), String> {
        let source_path = request.source.path.as_str();
        let (staged, wanted_folders, wanted_files) =
            (stage.clone(), folders.to_vec(), files.to_vec());
        tokio::task::spawn_blocking(move || prepare_stage(&staged, &wanted_folders, &wanted_files))
            .await
            .map_err(|_| "The transfer stopped unexpectedly; nothing was published".to_owned())??;
        self.update(|job| job.state = FileTransferState::Copying);
        let done = Arc::new(AtomicU64::new(0));
        let copied = copy_each(&self.token, files.to_vec(), |item, stop| {
            let done = done.clone();
            async move { self.copy_item(source_path, stage, &item, &done, stop).await }
        })
        .await?;
        if self.token.is_raised() {
            return Err(CANCELED.to_owned());
        }
        // Deepest first, so a folder that is closed to its owner is closed after its content is set.
        let mut by_depth = folders.to_vec();
        by_depth.sort_by_key(|item| std::cmp::Reverse(item.relative.matches('/').count()));
        let (staged, target) = (stage.to_owned(), destination.to_owned());
        tokio::task::spawn_blocking(move || {
            for item in &by_depth {
                staged.check()?;
                restore_mode(&staged.path.join(&item.relative), Some(item.mode))?;
            }
            publish_folder(&staged, &target, replacing, root_mode)
        })
        .await
        .map_err(|_| "The transfer stopped unexpectedly; nothing was published".to_owned())??;
        if request.delete_source {
            self.begin_deleting().await?;
            for (relative, copied) in &copied {
                let path = format!("{source_path}/{relative}");
                self.linked(|| self.source.delete(&path, Some(&copied.revision)))
                    .await
                    .map_err(|reason| delete_failed(&path, &reason))?;
            }
            // Deepest folders first, so each is empty by the time it is removed. A folder that
            // still holds what was not copied (a link) stays with it.
            let kept_some = self.job.lock().expect("job state").skipped > 0;
            let mut deepest: Vec<&Item> = folders.iter().collect();
            deepest.sort_by_key(|item| std::cmp::Reverse(item.relative.matches('/').count()));
            let paths = deepest
                .iter()
                .map(|item| format!("{source_path}/{}", item.relative))
                .chain(std::iter::once(source_path.to_owned()));
            for path in paths {
                match self.linked(|| self.source.delete(&path, None)).await {
                    Err(reason) if !kept_some => return Err(delete_failed(&path, &reason)),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    async fn copy_item(
        &self,
        source_path: &str,
        stage: &Stage,
        item: &Item,
        done: &Arc<AtomicU64>,
        stop: CancelToken,
    ) -> Result<(String, Copied), String> {
        stage.check()?;
        let source = format!("{source_path}/{}", item.relative);
        let target = stage.path.join(&item.relative).display().to_string();
        self.update(|job| job.current = Some(source.clone()));
        let landed_before = Arc::new(AtomicU64::new(0));
        let (job, done_total, last) = (self.job.clone(), done.clone(), landed_before.clone());
        let progress = Arc::new(move |landed: u64| {
            let previous = last.swap(landed, Ordering::SeqCst);
            let total = done_total.fetch_add(landed.saturating_sub(previous), Ordering::SeqCst)
                + landed.saturating_sub(previous);
            job.lock().expect("job state").bytes_done = total;
        });
        let mut options = CopyOptions {
            overwrite: false,
            control: Control {
                cancel: stop,
                ..self.control(progress)
            },
            ..Default::default()
        };
        // A staged folder left by an earlier try may hold the file already; a different one is replaced.
        let copied = match pull(&self.source, &source, &self.machine, &target, &options).await {
            Err(reason) if reason.contains("already exists") => {
                options.overwrite = true;
                pull(&self.source, &source, &self.machine, &target, &options).await?
            }
            other => other?,
        };
        stage.check()?;
        restore_mode(Path::new(&target), Some(item.mode))?;
        let leftover = item
            .size
            .saturating_sub(landed_before.load(Ordering::SeqCst));
        done.fetch_add(leftover, Ordering::SeqCst);
        self.update(|job| {
            job.files_done += 1;
            job.bytes_done = done.load(Ordering::SeqCst);
        });
        Ok((item.relative.clone(), copied))
    }

    /// Reads the source folder's tree: its folders and files, links and special files counted as skipped.
    async fn scan(&self, source_path: &str) -> Result<(Vec<Item>, Vec<Item>), String> {
        let mut folders = Vec::new();
        let mut files = Vec::new();
        let mut waiting = VecDeque::from([String::new()]);
        while let Some(relative) = waiting.pop_front() {
            let path = if relative.is_empty() {
                source_path.to_owned()
            } else {
                format!("{source_path}/{relative}")
            };
            let mut offset = 0;
            loop {
                let (entries, more) = self.linked(|| self.source.list(&path, offset)).await?;
                offset += entries.len() as u64;
                for entry in entries {
                    self.sort_entry(&relative, entry, &mut folders, &mut files, &mut waiting);
                }
                if !more {
                    break;
                }
            }
        }
        self.update(|job| {
            job.files_total = files.len() as u64;
            job.bytes_total = files.iter().map(|file| file.size).sum();
        });
        Ok((folders, files))
    }

    fn sort_entry(
        &self,
        parent: &str,
        entry: KernelDirectoryEntry,
        folders: &mut Vec<Item>,
        files: &mut Vec<Item>,
        waiting: &mut VecDeque<String>,
    ) {
        if entry.name.starts_with(STAGING_PREFIX) {
            return;
        }
        let relative = if parent.is_empty() {
            entry.name.clone()
        } else {
            format!("{parent}/{}", entry.name)
        };
        let item = Item {
            relative: relative.clone(),
            size: entry.size,
            mode: entry.mode,
        };
        match entry.kind {
            KernelFileKind::File => files.push(item),
            KernelFileKind::Directory => {
                folders.push(item);
                waiting.push_back(relative);
            }
            KernelFileKind::Symlink | KernelFileKind::Other => {
                self.update(|job| job.skipped += 1);
            }
        }
    }
}

/// Why a place is not free for a transfer: another transfer holds the name or something below
/// it (another name may do), or holds a folder around it (no name in it will).
enum Refusal {
    Name(PathBuf),
    Folder(PathBuf),
}

impl Refusal {
    fn into_message(self) -> String {
        let (Self::Name(held) | Self::Folder(held)) = &self;
        format!(
            "another transfer is already writing `{}`; wait for it to end, or choose keep_both",
            held.display()
        )
    }
}

/// A destination held by a transfer; it is released when the transfer lets go of it.
struct Settled {
    path: PathBuf,
    reserved: Arc<Mutex<BTreeSet<PathBuf>>>,
}

impl Drop for Settled {
    fn drop(&mut self) {
        self.reserved
            .lock()
            .expect("reserved destinations")
            .remove(&self.path);
    }
}

/// The hidden folder a transfer of a folder stages in, beside its destination. It is named by
/// the source (its machine too) and the destination, so only a transfer of the same item to the
/// same place continues what an earlier try staged.
pub fn folder_stage(source: &FileTransferEndpoint, destination: &Path) -> PathBuf {
    let parent = destination.parent().unwrap_or(Path::new("/"));
    parent.join(format!(
        "{STAGING_PREFIX}d-{}",
        digest16(&format!(
            "{}\0{}\0{}",
            source.kernel.as_deref().unwrap_or(""),
            source.path,
            destination.display()
        ))
    ))
}

/// Makes the staging folder hold the source's tree of folders, private to the kernel's user, and
/// nothing the source no longer has: a retried transfer finds what an earlier try staged, and a
/// file or folder removed from the source meanwhile (or turned into the other kind) is dropped.
fn prepare_stage(stage: &Stage, folders: &[Item], files: &[Item]) -> Result<(), String> {
    let wanted_folders: HashSet<&str> = folders.iter().map(|item| item.relative.as_str()).collect();
    let wanted_files: HashSet<&str> = files.iter().map(|item| item.relative.as_str()).collect();
    let sidecars: HashSet<String> = files
        .iter()
        .map(|item| {
            crate::agent_file_copy::staging_of(Path::new(&item.relative))
                .display()
                .to_string()
        })
        .collect();
    stage.prune(&wanted_folders, &wanted_files, &sidecars)?;
    for folder in folders {
        stage.check()?;
        create_private_dirs(&stage.path.join(&folder.relative))?;
    }
    stage.check()
}

/// Puts the finished staging folder where the item belongs; an item it replaces is set aside
/// first and removed only once the new one is in place.
fn publish_folder(
    stage: &Stage,
    destination: &Path,
    replacing: bool,
    root_mode: Option<u32>,
) -> Result<(), String> {
    stage.check()?;
    let aside = replacing.then(|| {
        destination.with_file_name(format!(
            "{STAGING_PREFIX}old-{}",
            digest16(&destination.display().to_string())
        ))
    });
    if let Some(aside) = &aside {
        let _ = remove_any(aside);
        std::fs::rename(destination, aside).map_err(|error| {
            format!("`{}` could not be replaced: {error}", destination.display())
        })?;
    }
    if let Err(error) = std::fs::rename(&stage.path, destination) {
        if let Some(aside) = &aside {
            let _ = std::fs::rename(aside, destination);
        }
        return Err(format!(
            "`{}` could not be put in place: {error}",
            destination.display()
        ));
    }
    let published = if stage.is_published_at(destination) {
        stage.restore_mode(root_mode).and_then(|()| {
            if stage.is_published_at(destination) {
                Ok(())
            } else {
                Err("The copied folder changed during publication".to_owned())
            }
        })
    } else {
        Err("The staging folder changed during publication".to_owned())
    };
    if let Err(reason) = published {
        let _ = std::fs::rename(destination, &stage.path);
        if let Some(aside) = &aside {
            let _ = std::fs::rename(aside, destination);
        }
        return Err(reason);
    }
    if let Some(aside) = aside {
        let _ = remove_any(&aside);
    }
    Ok(())
}

/// Removes what a failed transfer staged. A move can also fail once its folder is published, when
/// the source cannot be deleted: nothing is staged then.
fn clean_up(stage: &Stage, destination: &Path) -> Result<(), String> {
    if stage.is_published_at(destination) {
        return Ok(());
    }
    stage.cleanup()
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// A copy keeps the permissions of what it copies (its staging files and folders are private
/// until then); a copy whose permissions cannot be restored is not published.
fn restore_mode(path: &Path, mode: Option<u32>) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let Some(mode) = mode else {
        return Ok(());
    };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o7777)).map_err(
        |error| {
            format!(
                "The permissions of `{}` could not be restored: {error}",
                path.display()
            )
        },
    )
}

/// `path` and its missing parents, private to the kernel's user until the copy is whole.
fn create_private_dirs(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| format!("`{}` could not be created: {error}", path.display()))
}

fn digest16(text: &str) -> String {
    Sha256::digest(text.as_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn delete_failed(path: &str, reason: &str) -> String {
    let reason = reason.replace(UNREACHABLE_ADVICE, "");
    format!("The copy is complete and verified, but `{path}` could not be deleted from the source: {reason}. Nothing else was removed")
}

impl Entry {
    /// Queues the job's record as it stands now.
    fn save(&self, recorder: &Recorder) -> Pending {
        let job = self.job.lock().expect("job state");
        recorder.save(Record {
            job: job.clone(),
            request: self.request.clone(),
        })
    }
}

/// Forgets the oldest finished jobs beyond what is kept; the ids of those forgotten.
fn trim(entries: &mut VecDeque<Entry>) -> Vec<String> {
    let mut removed = Vec::new();
    while entries.len() > FINISHED_KEPT {
        let Some(position) = entries
            .iter()
            .position(|entry| entry.job.lock().expect("job state").state.is_finished())
        else {
            break;
        };
        if let Some(entry) = entries.remove(position) {
            removed.push(entry.job.lock().expect("job state").job_id.clone());
        }
    }
    removed
}

/// `path` with the links of its existing folders resolved; what does not exist yet stays as it is.
fn resolved(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut base = path;
    loop {
        if let Ok(real) = base.canonicalize() {
            return rest.iter().rev().fold(real, |at, part| at.join(part));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                base = parent;
            }
            _ => return path.to_owned(),
        }
    }
}

/// Whether a copy ended because the link stayed down, which the same transfer can continue.
fn link_stayed_down(reason: &str) -> bool {
    reason.contains("stayed unreachable")
}

/// Copies every item, a few at a time. `copy` is handed the token that stops it: when one item
/// fails or the job is canceled, the others stop at their next slice, and this ends only after
/// them. A write that is under way cannot be taken back; one that outlived the copy would put its
/// file into a staging folder that is being removed.
async fn copy_each<I, T, F, Fut>(
    cancel: &CancelToken,
    items: Vec<I>,
    copy: F,
) -> Result<Vec<T>, String>
where
    F: Fn(I, CancelToken) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let (stop_all, stop) = CancelToken::new();
    let results = futures_util::stream::iter(items)
        .take_while(|_| std::future::ready(!stop.is_raised()))
        .map(|item| copy(item, stop.clone()))
        .buffer_unordered(FILES_IN_FLIGHT);
    tokio::pin!(results);
    let mut copied = Vec::new();
    let mut failure = None;
    loop {
        let result = tokio::select! {
            () = cancel.raised(), if !stop.is_raised() => {
                let _ = stop_all.send(true);
                continue;
            }
            result = results.next() => result,
        };
        match result {
            Some(Ok(done)) => copied.push(done),
            // The staged bytes stay for a later resume; stopping the others would remove theirs.
            Some(Err(reason)) if failure.is_none() && link_stayed_down(&reason) => {
                return Err(reason);
            }
            Some(Err(reason)) => {
                let _ = stop_all.send(true);
                failure.get_or_insert(reason);
            }
            None => break,
        }
    }
    match failure {
        Some(reason) => Err(reason),
        None if cancel.is_raised() => Err(CANCELED.to_owned()),
        None => Ok(copied),
    }
}

#[cfg(test)]
mod staging_publication_tests {
    use super::*;

    #[test]
    fn l9_a_replaced_staging_root_cannot_replace_the_destination() {
        let root = crate::test_support::TestWorktree::new("stage-publication-identity");
        let path = root.path().join("stage");
        let stage = Stage::open(path.clone()).unwrap();
        std::fs::write(path.join("new"), b"copied bytes").unwrap();
        let held = root.path().join("moved-stage");
        std::fs::rename(&path, &held).unwrap();
        let destination = root.path().join("destination");
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(destination.join("keep"), b"original bytes").unwrap();
        let victim = root.path().join("victim");
        std::fs::create_dir(&victim).unwrap();
        std::fs::write(victim.join("keep"), b"untouched bytes").unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        assert!(publish_folder(&stage, &destination, true, Some(0o755)).is_err());
        assert_eq!(
            std::fs::read(destination.join("keep")).unwrap(),
            b"original bytes"
        );
        assert_eq!(
            std::fs::read(victim.join("keep")).unwrap(),
            b"untouched bytes"
        );
        assert_eq!(std::fs::read(held.join("new")).unwrap(), b"copied bytes");
    }
}

#[cfg(test)]
mod copy_each_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    /// One item fails while another is being written: nothing may still write once the copy has
    /// ended, or its file lands in a staging folder that is being removed.
    #[tokio::test]
    async fn a_failed_copy_ends_only_after_the_files_being_written() {
        let writing = Arc::new(tokio::sync::Notify::new());
        let written = Arc::new(AtomicBool::new(false));
        let outcome = copy_each(
            &CancelToken::default(),
            vec!["fails", "writes"],
            |item, _| {
                let (writing, written) = (writing.clone(), written.clone());
                async move {
                    if item == "fails" {
                        writing.notified().await;
                        return Err("this file failed".to_owned());
                    }
                    let write = tokio::task::spawn_blocking(move || {
                        writing.notify_one();
                        std::thread::sleep(Duration::from_millis(300));
                        written.store(true, Ordering::SeqCst);
                    });
                    write.await.map_err(|error| error.to_string())
                }
            },
        )
        .await;
        assert_eq!(outcome, Err("this file failed".to_owned()));
        assert!(
            written.load(Ordering::SeqCst),
            "a file is still being written"
        );
    }

    /// The others stop at once instead of being copied to their end, and no further one starts.
    #[tokio::test]
    async fn a_failed_copy_stops_the_others_and_starts_no_more() {
        let started = Arc::new(AtomicUsize::new(0));
        let items: Vec<usize> = (0..50).collect();
        let outcome = tokio::time::timeout(
            Duration::from_secs(10),
            copy_each(&CancelToken::default(), items, |item, stop| {
                started.fetch_add(1, Ordering::SeqCst);
                async move {
                    if item == 0 {
                        return Err::<(), _>("this file failed".to_owned());
                    }
                    stop.raised().await;
                    Err(CANCELED.to_owned())
                }
            }),
        )
        .await
        .expect("the others are stopped");
        assert_eq!(outcome, Err("this file failed".to_owned()));
        assert!(started.load(Ordering::SeqCst) <= FILES_IN_FLIGHT);
    }

    #[tokio::test]
    async fn a_canceled_copy_waits_for_its_files_too() {
        let (raise, cancel) = CancelToken::new();
        let ended = Arc::new(AtomicUsize::new(0));
        let copying = copy_each(&cancel, vec![0, 1, 2], |_, stop| {
            let ended = ended.clone();
            async move {
                stop.raised().await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                ended.fetch_add(1, Ordering::SeqCst);
                Err::<(), _>(CANCELED.to_owned())
            }
        });
        let (outcome, _) = tokio::join!(copying, async { raise.send(true) });
        assert_eq!(outcome, Err(CANCELED.to_owned()));
        assert_eq!(ended.load(Ordering::SeqCst), 3);
    }

    /// The staged bytes of a link that stayed down are kept, so its files are not stopped, which
    /// would remove them.
    #[tokio::test]
    async fn a_link_that_stayed_down_stops_no_other_file() {
        let stopped = Arc::new(AtomicBool::new(false));
        let outcome = copy_each(&CancelToken::default(), vec![0, 1], |item, stop| {
            let stopped = stopped.clone();
            async move {
                if item == 0 {
                    return Err::<(), _>("The machine stayed unreachable for 3 s".to_owned());
                }
                stop.raised().await;
                stopped.store(true, Ordering::SeqCst);
                Err(CANCELED.to_owned())
            }
        })
        .await;
        assert!(outcome.unwrap_err().contains("stayed unreachable"));
        assert!(!stopped.load(Ordering::SeqCst));
    }

    #[test]
    fn a_failure_after_publication_finds_nothing_staged_to_remove() {
        let base = tempfile::tempdir().unwrap();
        let (staged, target) = (base.path().join(".staged"), base.path().join("copy"));
        let stage = Stage::open(staged.clone()).unwrap();
        std::fs::write(staged.join("file"), "text").unwrap();
        publish_folder(&stage, &target, false, None).unwrap();
        assert_eq!(clean_up(&stage, &target), Ok(()));
        assert_eq!(std::fs::read(target.join("file")).unwrap(), b"text");
    }

    #[test]
    fn a_failure_before_publication_removes_what_was_staged() {
        let base = tempfile::tempdir().unwrap();
        let (staged, target) = (base.path().join(".staged"), base.path().join("copy"));
        std::fs::create_dir(&target).unwrap();
        let stage = Stage::open(staged.clone()).unwrap();
        std::fs::write(staged.join("file"), "text").unwrap();
        assert_eq!(clean_up(&stage, &target), Ok(()));
        assert!(!staged.exists());
        assert!(target.exists(), "another folder of that name is left alone");
    }
}
