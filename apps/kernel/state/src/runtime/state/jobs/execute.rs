use super::handover::{ActiveJob, JobProgress, Shutdown};
use super::never_fit::Shortfall;
use super::pending_return::PendingReturn;
use super::remote::Remote;
use super::*;
use crate::local::OffloadPolicy;
use crate::room_exec::{ExecOutcome, ExecOutput, ExecStream, OUTPUT_LOSS_NOTICE};
use std::io::{Read, Seek, SeekFrom, Write};
use zeroize::Zeroizing;

/// Output is protected as complete lines, including values that cross relay chunk boundaries.
pub struct Output {
    pending: Vec<u8>,
    pub tail: String,
    file: std::fs::File,
    pub log: String,
    discarding_line: bool,
    /// Lines the log could not keep since its last successful write, and why.
    unkept: Option<(usize, String)>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct OutputCheckpoint {
    pending: Vec<u8>,
    tail: String,
    discarding_line: bool,
    unkept: Option<(usize, String)>,
}

impl Output {
    pub fn path(state: &KernelRuntimeState, record: &Record) -> PathBuf {
        state
            .owned
            .config_projection
            .snapshot()
            .private_runtime_state_root()
            .join("jobs")
            .join(&record.job_id)
            .join("output.log")
    }

    /// Reads only the already-sanitized bytes the previous kernel kept.
    pub fn saved_tail(path: &Path, limit: usize) -> std::io::Result<String> {
        let mut file = std::fs::File::open(path)?;
        let start = file.metadata()?.len().saturating_sub(limit as u64);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(limit as u64).read_to_end(&mut bytes)?;
        let first = bytes
            .iter()
            .take_while(|&&byte| byte & 0xc0 == 0x80)
            .count();
        Ok(String::from_utf8_lossy(&bytes[first..]).into_owned())
    }

    pub fn read_tail(state: &KernelRuntimeState, record: &Record) -> std::io::Result<String> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(Self::path(state, record))?;
        let start = file.metadata()?.len().saturating_sub(TAIL_BYTES as u64);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(TAIL_BYTES as u64).read_to_end(&mut bytes)?;
        let first = if start == 0 {
            0
        } else {
            // A newline at the end leaves no later line to show.
            bytes[..bytes.len().saturating_sub(1)]
                .iter()
                .position(|&byte| byte == b'\n')
                .map(|i| i + 1)
                .unwrap_or_else(|| bytes.iter().take_while(|&byte| byte & 0xc0 == 0x80).count())
        };
        Ok(String::from_utf8_lossy(&bytes[first..]).into_owned())
    }

    pub fn new(state: &KernelRuntimeState, record: &Record) -> Result<Self, DaemonError> {
        let path = Self::path(state, record);
        std::fs::create_dir_all(path.parent().expect("job output has a directory"))
            .map_err(|e| ledger::error(e.to_string()))?;
        let file = std::fs::File::create(&path)
            .map_err(|e| ledger::error(format!("Cannot keep job output: {e}")))?;
        Ok(Self {
            pending: vec![],
            tail: String::new(),
            file,
            log: path.to_string_lossy().into_owned(),
            discarding_line: false,
            unkept: None,
        })
    }

    pub fn take_checkpoint(&mut self) -> OutputCheckpoint {
        OutputCheckpoint {
            pending: std::mem::take(&mut self.pending),
            tail: std::mem::take(&mut self.tail),
            discarding_line: self.discarding_line,
            unkept: self.unkept.take(),
        }
    }

    pub fn reopen(
        state: &KernelRuntimeState,
        record: &Record,
        checkpoint: OutputCheckpoint,
        file: std::fs::File,
    ) -> Self {
        Self {
            pending: checkpoint.pending,
            tail: checkpoint.tail,
            file,
            log: Self::path(state, record).to_string_lossy().into_owned(),
            discarding_line: checkpoint.discarding_line,
            unkept: checkpoint.unkept,
        }
    }

    pub fn keep_log(&self) -> std::io::Result<std::os::fd::OwnedFd> {
        self.file.try_clone().map(Into::into)
    }

    /// Every complete line reaches the tail and the pending buffer stays bounded even while the log
    /// cannot be written; the first failed log write is returned once the bytes are processed.
    fn push(
        &mut self,
        state: &KernelRuntimeState,
        room: &str,
        bytes: &[u8],
        finish: bool,
    ) -> Result<(), DaemonError> {
        let bytes = if self.discarding_line {
            match bytes.iter().position(|byte| *byte == b'\n') {
                Some(end) => {
                    self.discarding_line = false;
                    &bytes[end + 1..]
                }
                None => {
                    return Ok(());
                }
            }
        } else {
            bytes
        };
        self.pending.extend_from_slice(bytes);
        let mut kept = Ok(());
        while let Some(end) = self
            .pending
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|i| i + 1)
            .or_else(|| (finish && !self.pending.is_empty()).then_some(self.pending.len()))
        {
            let line: Vec<_> = self.pending.drain(..end).collect();
            let mut text = if line.len() > 1024 * 1024 {
                "[job output line withheld: over 1 MiB]".into()
            } else {
                super::super::agent_process_output::sanitize(&line)
            };
            text = state
                .owned
                .room_secret_observations
                .scrub(room, text)
                .unwrap_or_else(|_| "[sensitive job output withheld]".into());
            text.push('\n');
            self.add_to_tail(&text);
            kept = kept.and(self.keep(&text));
        }
        // A producer cannot consume unbounded memory with one unterminated line.
        if self.pending.len() > 1024 * 1024 {
            self.pending.clear();
            self.discarding_line = true;
            kept = kept.and(self.keep("[job output line withheld: over 1 MiB]\n"));
        }
        kept
    }
    fn add_to_tail(&mut self, text: &str) {
        self.tail.push_str(text);
        if self.tail.len() > TAIL_BYTES {
            let mut start = self.tail.len() - TAIL_BYTES;
            while !self.tail.is_char_boundary(start) {
                start += 1;
            }
            self.tail.drain(..start);
        }
    }
    /// Writes one line to the log. A line the log cannot take stays only in the tail; the tail
    /// says when the log first fails, and the log marks the gap once it takes lines again.
    fn keep(&mut self, text: &str) -> Result<(), DaemonError> {
        let line = match &self.unkept {
            Some((count, reason)) => {
                format!("[{count} lines of job output not kept: {reason}]\n{text}")
            }
            None => text.to_owned(),
        };
        match self.file.write_all(line.as_bytes()) {
            Ok(()) => {
                self.unkept = None;
                Ok(())
            }
            Err(error) => {
                let reason = error.to_string();
                match &mut self.unkept {
                    Some((count, _)) => *count += 1,
                    None => {
                        self.add_to_tail(&format!(
                            "[job output log not kept: {reason}; lines from here on may be missing from the log]\n"
                        ));
                        self.unkept = Some((1, reason.clone()));
                    }
                }
                Err(ledger::error(format!("Cannot keep job output: {reason}")))
            }
        }
    }
    /// Flushes the log; when lines are missing from it, the tail ends with how many and why.
    fn close(&mut self) -> Result<(), DaemonError> {
        let flushed = self.file.flush().map_err(|e| ledger::error(e.to_string()));
        if let Some((count, reason)) = &self.unkept {
            let notice =
                format!("[{count} lines of job output were not kept in the log: {reason}]\n");
            if !self.tail.ends_with(&notice) {
                self.add_to_tail(&notice);
            }
        }
        flushed
    }
    /// Writes a notice of the kernel's own. A line the producer left unfinished ends first and the
    /// discard of an over-long line stops, so the notice is neither joined to it nor swallowed.
    pub fn notice(
        &mut self,
        state: &KernelRuntimeState,
        room: &str,
        text: &str,
    ) -> Result<(), DaemonError> {
        self.discarding_line = false;
        let pending = self.push(state, room, &[], true);
        pending.and(self.push(state, room, text.as_bytes(), true))
    }
    pub fn page(
        &mut self,
        state: &KernelRuntimeState,
        room: &str,
        page: &ExecOutput,
    ) -> Result<(), DaemonError> {
        let mut kept = Ok(());
        for chunk in &page.chunks {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&chunk.data_base64)
                .map_err(|_| ledger::error("Job output is not valid base64"))?;
            // Eviction interrupts producer line framing, including an overlong line being discarded.
            if chunk.stream == ExecStream::Stderr
                && bytes.as_slice() == OUTPUT_LOSS_NOTICE.as_bytes()
            {
                kept = kept.and(self.notice(state, room, OUTPUT_LOSS_NOTICE));
            } else {
                kept = kept.and(self.push(state, room, &bytes, false));
            }
        }
        if page.outcome.is_some() {
            kept = kept.and(self.push(state, room, &[], true));
        }
        kept
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_bytes(&self) -> usize {
        self.pending.len()
    }
}

pub fn selected_environment(
    state: &KernelRuntimeState,
    record: &Record,
) -> Result<BTreeMap<String, Zeroizing<String>>, DaemonError> {
    if record.request.env.is_empty() {
        return Ok(BTreeMap::new());
    }
    let session = state.owned.session_store.get_session(&record.room_id)?;
    let project = state
        .owned
        .session_store
        .environment_project(&session)
        .ok_or_else(|| {
            ledger::error(
                "The job names environment entries but this Room has no Project Environment",
            )
        })?;
    let environment = state
        .environment_store()
        .load(project.id())?
        .ok_or_else(|| ledger::error("This Project has no saved Environment"))?;
    let variables: BTreeMap<_, _> =
        crate::project_environment::parse_variables(&environment.variables)
            .map_err(ledger::error)?
            .into_iter()
            .collect();
    let config = state.owned.config_projection.snapshot();
    let mut selected = BTreeMap::new();
    for name in &record.request.env {
        if crate::project_environment::project_environment_protected_name(name) {
            return Err(ledger::error(
                "The job requested a protected environment name",
            ));
        }
        let value = if environment.secrets.iter().any(|secret| secret == name) {
            let vault = crate::secret::project_environment_vault(&config)?;
            vault.find_secret(&crate::project_environment::project_environment_vault_service(project.id()), name)?.ok_or_else(|| ledger::error(format!("Project Environment entry {name} is missing; fill it in the Environment first")))?
        } else {
            variables.get(name).cloned().ok_or_else(|| {
                ledger::error(format!("{name} is not a Project Environment entry"))
            })?
        };
        if value.contains('\0') {
            return Err(ledger::error(format!("Project Environment entry {name} contains a null byte; update it before running the job")));
        }
        selected.insert(name.to_string(), Zeroizing::new(value));
    }
    Ok(selected)
}

impl KernelRuntimeState {
    pub async fn execute_job(
        &self,
        wake: AgentWake,
        mut record: Record,
        mut cancelled: watch::Receiver<bool>,
        inherited: Option<(Output, ActiveJob, JobProgress)>,
    ) {
        let (mut output, progress) = match inherited {
            Some((output, active, progress)) => (output, Some((active, progress))),
            None => loop {
                match Output::new(self, &record) {
                    Ok(output) => break (output, None),
                    Err(error) if record.remote.awaits_command() && !*cancelled.borrow() => {
                        tracing::warn!(%error, job_id = %record.job_id, "job output log cannot be opened; retrying");
                        tokio::time::sleep(local_storage_retry()).await;
                    }
                    Err(error) => {
                        if record.remote.awaits_command() {
                            self.stop_named_command(&record).await;
                            self.give_up_pending_return(&mut record);
                            self.settle_or_warn(&record).await;
                            if let (Some(allocation), Some(revision)) =
                                (&record.allocation_ref, &record.capability_revision)
                            {
                                record.deleted = self
                                    .job_compute_release_ref(allocation, revision)
                                    .await
                                    .is_ok();
                            }
                        }
                        let result = failed(&record, error.to_string());
                        self.finish_job(&wake, &mut record, result).await;
                        return;
                    }
                }
            },
        };
        let mut result = if matches!(record.remote, RemoteStage::Running { .. }) {
            let reader = match progress {
                Some(reader) => reader,
                None => (self.track_job().await, JobProgress::default()),
            };
            self.resume_remote_job(&mut record, &mut output, &mut cancelled, reader)
                .await
        } else if let Some((active, progress)) = progress {
            self.resume_local_job(&mut record, &mut output, &mut cancelled, active, progress)
                .await
        } else {
            match selected_environment(self, &record) {
                Err(error) => Err(error),
                Ok(_) if record.saved_only(&wake) && *cancelled.borrow() => {
                    Ok(cancelled_result(&record))
                }
                Ok(environment) if record.saved_only(&wake) => {
                    self.run_local_job(&mut record, &environment, &mut output, &mut cancelled)
                        .await
                }
                Ok(environment) => {
                    self.run_job(&mut record, &environment, &mut output, &mut cancelled, None)
                        .await
                }
            }
        };
        if matches!(&result, Err(DaemonError::MachineRequest { code, .. }) if code == "job_move_remote")
        {
            result = self
                .move_queued_job(&mut record, &mut output, &mut cancelled)
                .await;
        }
        if record.allocation_ref.is_none() {
            if let Some(receipt) = self
                .job_wake_driver
                .as_ref()
                .and_then(|driver| driver.read(&record.job_id).ok())
            {
                record.allocation_ref = receipt.allocation_ref;
                record.capability_revision = receipt.capability_revision;
            }
        }
        let _ = output.push(self, &record.room_id, &[], true);
        let mut result = result.unwrap_or_else(|error| {
            let _ = output.push(self, &record.room_id, error.to_string().as_bytes(), true);
            record.result.clone().unwrap_or_else(|| {
                failed(&record, "Job failed; see the protected output log".into())
            })
        });
        output.close().ok();
        let config = self.owned.config_projection.snapshot();
        let artifact = crate::artifacts::OperationalArtifactStore::open(
            config.operational_artifact_root(),
            config.operational_artifact_index_path(),
        )
        .and_then(|store| {
            store.store_existing_file(crate::artifacts::StoreArtifactRequest {
                source_path: PathBuf::from(&output.log),
                display_name: format!("{}.log", record.job_id),
                source_kind: "job_output".into(),
                media_type: Some("text/plain".into()),
                enqueue_archive: false,
                session_id: (!record.is_owners()).then(|| record.room_id.clone()),
                attachment_id: None,
                workspace_id: None,
                worktree_path: Some(record.workspace.to_string_lossy().into_owned()),
                metadata: BTreeMap::from([("job_id".into(), record.job_id.clone().into())]),
            })
        });
        if self.job_wake_driver.as_ref().is_some_and(|driver| {
            driver
                .owner_stops
                .lock()
                .expect("job stops")
                .remove(&record.job_id)
        }) {
            result.outcome = JobOutcome::OutsideEnd;
        }
        if let Some(driver) = &self.job_wake_driver {
            driver
                .remote_samples
                .lock()
                .expect("remote job samples")
                .remove(&record.job_id);
        }
        result.output_tail = output.tail;
        result.log = match artifact {
            Ok(artifact) => artifact.operational_path.to_string_lossy().into_owned(),
            Err(_) => output.log,
        };
        if record.result.is_none() {
            result.duration_ms = crate::session::unix_epoch_ms()
                .saturating_sub(record.running_at_ms.unwrap_or(record.started_at_ms));
        }
        // The cause saved with a cancelled result is the first request that asked for the stop.
        let cause = self.job_wake_driver.as_ref().and_then(|driver| {
            driver
                .cancel_causes
                .lock()
                .expect("job cancel causes")
                .remove(&record.job_id)
        });
        if result.outcome == JobOutcome::Cancelled {
            record.cancel_cause = cause;
        }
        self.finish_job(&wake, &mut record, result).await;
    }

    async fn move_queued_job(
        &self,
        record: &mut Record,
        output: &mut Output,
        cancelled: &mut watch::Receiver<bool>,
    ) -> Result<JobResult, DaemonError> {
        let destination = self
            .job_wake_driver
            .as_ref()
            .and_then(|driver| {
                driver
                    .remote_moves
                    .lock()
                    .expect("job moves")
                    .remove(&record.job_id)
            })
            .ok_or_else(|| {
                ledger::error("The queued job's destination was lost. Run the job again.")
            })?;
        let requested_origin = match destination {
            RemoteMove::Allocate(origin) => Some(origin),
            RemoteMove::Enrolled { kernel } => {
                record.request.machine = Some(JobMachineTarget::Enrolled {
                    kernel,
                    directory: None,
                });
                record.placement = JobPlacement::Remote;
                save_record(self, record)?;
                None
            }
        };
        let environment = selected_environment(self, record)?;
        self.run_job(record, &environment, output, cancelled, requested_origin)
            .await
    }

    async fn run_job(
        &self,
        record: &mut Record,
        environment: &BTreeMap<String, Zeroizing<String>>,
        output: &mut Output,
        cancelled: &mut watch::Receiver<bool>,
        requested_origin: Option<crate::runtime::kernel_gateway::Origin>,
    ) -> Result<JobResult, DaemonError> {
        if let Some(target) = record.request.machine.clone() {
            return self
                .run_job_on_named_machine(record, &target, environment, output, cancelled)
                .await;
        }
        let command = validate(&record.request)?;
        let admission = crate::runtime::process_resources::LaunchAdmission::default();
        let busy = admission.would_wait(
            &format!("{}:probe", record.job_id),
            &command,
            &record.cwd,
            u64::from(record.request.needs.memory_gib.unwrap_or(0)) * 1024 * 1024 * 1024,
        );
        let heavy = record.request.needs.memory_gib.is_some()
            || record.request.needs.cpus.is_some_and(|cpus| cpus > 1)
            || admission.is_heavy(&command, &record.cwd);
        let policy = self.effective_remote_jobs_policy(&record.room_id, &record.agent_id)?;
        // A job this machine can never run still asks other machines first, whatever the policy.
        let shortfall = Shortfall::of(
            &record.request.needs,
            admission.capacity(),
            std::thread::available_parallelism().map_or(u32::MAX, |cpus| cpus.get() as u32),
        );
        let remote = requested_origin.is_some()
            || shortfall.is_some()
            || match policy {
                OffloadPolicy::Off => false,
                OffloadPolicy::WhenBusy => busy,
                OffloadPolicy::AlwaysHeavy => heavy,
            };
        if *cancelled.borrow() {
            return Ok(cancelled_result(record));
        }
        if remote {
            let origin = match requested_origin {
                Some(origin) => origin,
                None => {
                    self.job_acquisition_subject(&record.job_id)?;
                    crate::runtime::kernel_gateway::Origin {
                        grant_id: format!("job:{}", record.job_id),
                        harness: self
                            .agent_harness_name(&record.room_id, &record.agent_id)
                            .unwrap_or_else(|| "Chariox".into()),
                        background_work: None,
                    }
                }
            };
            record.state = "allocating".into();
            record.placement = JobPlacement::Remote;
            save_record(self, record)?;
            let needs = effective_needs(record);
            let acquired = tokio::select! {
                acquired = self.job_compute_acquire(&record.job_id, &needs, record.request.timeout_s, &origin) => acquired,
                _ = cancelled.changed() => {
                    // The service records a cancellation fence before looking up the allocation,
                    // so a delayed acquire can never create a machine after this cleanup.
                    self.job_compute_release_job_ref(&record.job_id).await?;
                    record.deleted = true;
                    return Ok(cancelled_result(record));
                }
            };
            if let Some(receipt) = self
                .job_wake_driver
                .as_ref()
                .and_then(|driver| driver.read(&record.job_id).ok())
            {
                record.allocation_ref = receipt.allocation_ref;
                record.capability_revision = receipt.capability_revision;
                record.deleted |= receipt.deleted;
            }
            match acquired {
                Ok(machine) => {
                    let class = machine
                        .class
                        .as_ref()
                        .expect("a job allocation carries its class");
                    record.allocation_ref = Some(class.allocation_ref.clone());
                    record.capability_revision = Some(class.capability_revision.clone());
                    record.machine_label = Some(machine.machine_label.clone());
                    record.address = machine.address.clone();
                    record.class_id = Some(class.class_id.clone());
                    record.rate_per_minute = Some(class.rate_per_minute.clone());
                    // The allocation budget is an upper bound, not a duration estimate.
                    save_record(self, record)?;
                    let result = self
                        .run_remote_job(record, &machine, environment, output, cancelled)
                        .await;
                    let was_cancelled = *cancelled.borrow();
                    return self
                        .complete_remote_job(record, output, result, was_cancelled)
                        .await;
                }
                Err(error) if shortfall.is_some() => {
                    let answer = if is_capacity_failure(&error) {
                        "no other machine can take it".into()
                    } else {
                        format!("asking another machine failed: {error}")
                    };
                    let shortfall = shortfall.as_ref().expect("guarded");
                    return self.refuse_never_fit(record, output, shortfall, &answer);
                }
                Err(error) if local_fallback_notice(&error).is_some() => {
                    let capacity = is_capacity_failure(&error);
                    record.placement = JobPlacement::Local;
                    record.remote_refusal =
                        (record.remote_available && capacity).then(|| "no_capacity".into());
                    record.state = "queued".into();
                    save_record(self, record)?;
                    let notice = local_fallback_notice(&error).expect("checked by the guard");
                    if gave_up_machine(&error) {
                        self.owned.record_internal_notice_for_agent(
                            &record.room_id,
                            None,
                            Some(&record.agent_id),
                            self.owned
                                .attachment_store
                                .list_session_attachment_ids(&record.room_id),
                            format!("Job {}: {}", record.job_id, notice.trim_end()),
                        );
                    }
                    if record.remote_available {
                        output.push(self, &record.room_id, notice.as_bytes(), false)?;
                    }
                }
                Err(error) => return Err(error),
            }
        }
        self.run_local_job(record, environment, output, cancelled)
            .await
    }

    /// The one result every client shows for a job no machine can ever run.
    fn refuse_never_fit(
        &self,
        record: &mut Record,
        output: &mut Output,
        shortfall: &Shortfall,
        answer: &str,
    ) -> Result<JobResult, DaemonError> {
        record.placement = JobPlacement::Local;
        record.remote_refusal = record.remote_available.then(|| "no_capacity".into());
        output.push(
            self,
            &record.room_id,
            shortfall.refusal(answer).as_bytes(),
            true,
        )?;
        let mut result = failed(record, String::new());
        result.outcome = JobOutcome::CapacityUnavailable;
        Ok(result)
    }

    pub async fn complete_remote_job(
        &self,
        record: &mut Record,
        output: &mut Output,
        result: Result<JobResult, DaemonError>,
        cancelled: bool,
    ) -> Result<JobResult, DaemonError> {
        let upload_timed_out = !cancelled
            && matches!(
                &result,
                Err(DaemonError::MachineRequest { code, .. }) if code == "job_upload_time_limit"
            );
        let release = self.held_job_release(record).await;
        if matches!(release, Some(super::held::HeldRelease::Deleted)) {
            self.mark_held_job_deleted(record);
        }
        // A held machine that is being released takes its command with it: there is nothing to
        // stop by name, and the release notice below is the one thing to say about it.
        let machine_going = release.is_some();
        let result = match result {
            Err(_) if cancelled && record.deleted => Ok(cancelled_result(record)),
            Err(_) if cancelled => {
                if !machine_going {
                    self.stop_named_command(record).await;
                }
                uncollected_stop(self, record, output, JobOutcome::Cancelled, machine_going)
            }
            Err(error) if record.remote.awaits_command() => {
                // Its end was never read: stop it by deleting its worker (a held machine is not
                // deleted, so its command is stopped by name); nothing is collected.
                if !machine_going {
                    if let Some(notice) = self.stop_named_command(record).await {
                        let _ = output.push(self, &record.room_id, notice.as_bytes(), true);
                    }
                }
                self.give_up_pending_return(record);
                Err(error)
            }
            result => result,
        };
        let mut result = result.unwrap_or_else(|error| {
            // The release notice says why the job ended; a machine-released error would repeat it.
            if !(machine_going && is_machine_removed_error(&error)) {
                let _ = output.push(self, &record.room_id, error.to_string().as_bytes(), true);
            }
            failed(record, "Job failed; see the protected output log".into())
        });
        if let Some(release) = release {
            output.notice(self, &record.room_id, release.notice())?;
        } else if record.remote.holds_worker() {
            output.notice(self, &record.room_id, kept_worker_notice(record))?;
        }
        if upload_timed_out {
            result.outcome = JobOutcome::TimeLimit;
        }
        output.close()?;
        result.output_tail = output.tail.clone();
        result.log = output.log.clone();
        result.duration_ms = crate::session::unix_epoch_ms()
            .saturating_sub(record.running_at_ms.unwrap_or(record.started_at_ms));
        // Execution and file return are complete. A service restart during
        // deletion must not erase their result, including after kernel recovery.
        record.result = Some(result.clone());
        if record.remote.holds_worker() {
            save_record(self, record)?;
            return Ok(result);
        }
        if record.request.machine.is_some() {
            // The agent keeps holding the machine: nothing is released. The settled stage and the
            // whole result are saved before the uploaded workspace goes, so a restart between the
            // two finds a finished job whose cleanup is left, never a pending return.
            save_record(self, record)?;
            // Status or recovery retries the saved cleanup plan after an upload deadline.
            if !upload_timed_out {
                self.settle_or_warn(record).await;
            }
            return Ok(result);
        }
        self.forget_pending_return(&record.job_id);
        record.state = "deleting".into();
        save_record(self, record)?;
        match self
            .job_compute_release_ref(
                record.allocation_ref.as_deref().expect("remote allocation"),
                record
                    .capability_revision
                    .as_deref()
                    .expect("remote capability"),
            )
            .await
        {
            Ok(()) => record.deleted = true,
            Err(error) => {
                let notice = format!("Job finished; remote machine cleanup is pending: {error}. Check this job again to retry cleanup.\n");
                output.push(self, &record.room_id, notice.as_bytes(), true)?;
            }
        }
        save_record(self, record)?;
        Ok(result)
    }

    pub async fn run_remote_job(
        &self,
        record: &mut Record,
        machine: &super::super::job_compute::JobMachine,
        environment: &BTreeMap<String, Zeroizing<String>>,
        output: &mut Output,
        cancelled: &mut watch::Receiver<bool>,
    ) -> Result<JobResult, DaemonError> {
        if *cancelled.borrow() {
            return Ok(cancelled_result(record));
        }
        let (remote, plan) = if record.request.machine_only
            || record.request.target_directory().is_some()
        {
            if matches!(
                record.request.machine,
                Some(JobMachineTarget::Allocation(_))
            ) {
                record.held_kernel_id = Some(machine.kernel_id.clone());
            }
            self.remember_remote_job(record, machine)?;
            (
                Remote::without_workspace(machine.grant.clone(), record).await?,
                None,
            )
        } else {
            record.state = "uploading".into();
            save_record(self, record)?;
            let held = record.request.machine.is_some();
            let limit = Duration::from_secs(record.request.timeout_s);
            let mut stop = cancelled.clone();
            let preparation = self.prepare_remote_workspace(record, machine, cancelled);
            let (remote, plan) = if held {
                tokio::select! {
                    answer = tokio::time::timeout(limit, preparation) => match answer {
                        Ok(Ok(prepared)) => prepared,
                        Ok(Err(error)) => return Err(ledger::error(format!(
                            "The job stopped before the command started while uploading the workspace. {error} Check chariox.machines.status and retry once the machine is reachable."
                        ))),
                        Err(_) => return Err(DaemonError::MachineRequest {
                            code: "job_upload_time_limit".into(),
                            message: "The job reached its time limit while uploading the workspace, before the command started. Check chariox.machines.status. Retry with a longer timeout if the machine is reachable. A job status check retries workspace cleanup.".into(),
                        }),
                    },
                    _ = async {
                        // Recovery replaces the old supervisor's channel without requesting cancellation.
                        let requested = stop.wait_for(|stopped| *stopped).await.is_ok();
                        if !requested {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        return Err(ledger::error("Job cancelled during workspace upload"));
                    }
                }
            } else {
                preparation.await?
            };
            (remote, Some(plan))
        };
        if *cancelled.borrow() {
            return Err(ledger::error("Job cancelled during workspace upload"));
        }
        record.state = "starting".into();
        save_record(self, record)?;
        let exec_id = remote
            .open(
                validate(&record.request)?,
                Some(effective_needs(record)),
                "command-open",
            )
            .await?;
        // The command runs from its open: keep which execution it is before anything else can fail.
        record.advance(StageEvent::Open {
            room: remote.room().into(),
            exec_id: exec_id.clone(),
        })?;
        record.running_at_ms = Some(crate::session::unix_epoch_ms());
        self.save_held_record(record, cancelled).await?;
        let input = command_input(&record.request, environment, &record.job_id)?;
        let next = remote.write(&exec_id, 0, input.as_bytes()).await?;
        remote.close_stdin(&exec_id, next).await?;
        self.job_compute_started(machine).await?;
        record.state = "running".into();
        self.save_held_record(record, cancelled).await?;
        let reader = (self.track_job().await, JobProgress::default());
        self.supervise_remote(record, output, cancelled, reader, Some((remote, plan)))
            .await
    }

    async fn prepare_remote_workspace(
        &self,
        record: &mut Record,
        machine: &super::super::job_compute::JobMachine,
        cancelled: &watch::Receiver<bool>,
    ) -> Result<(Remote, PendingReturn), DaemonError> {
        let worktree = record.workspace.clone();
        let root = record.transfer_root().to_path_buf();
        let outputs = record.request.outputs.clone();
        let (base, upload) = tokio::task::spawn_blocking(move || {
            let workspace = crate::jobs::TransferWorkspace::new(&worktree, &root)?;
            Ok::<_, DaemonError>((workspace.snapshot(&outputs)?, workspace.snapshot(&[])?))
        })
        .await
        .map_err(|error| ledger::error(format!("Cannot read the job workspace. {error}")))??;
        let located = Remote::locate(machine.grant.clone(), &record.job_id).await?;
        // From here the machine may come to hold the only copy of the outputs, and a held machine
        // keeps the uploaded workspace until it is removed: keep where it is and what collecting
        // needs before the first byte goes up, so nothing after it can lose them or leave them
        // behind. The worker is released only once the command's end is read and its files are
        // home, or it is stopped; a held machine's workspace is removed then.
        let plan = PendingReturn {
            root: located.root.clone(),
            kernel_id: machine.kernel_id.clone(),
            base,
            uploaded: upload,
        };
        plan.save(self, &record.job_id)?;
        self.remember_remote_job(record, machine)?;
        let remote = Remote::prepare(
            machine.grant.clone(),
            record,
            &located,
            &plan.uploaded,
            cancelled,
        )
        .await?;
        Ok((remote, plan))
    }

    fn remember_remote_job(
        &self,
        record: &mut Record,
        machine: &super::super::job_compute::JobMachine,
    ) -> Result<(), DaemonError> {
        record.advance(StageEvent::Plan)?;
        if let Err(error) = save_record(self, record) {
            // Nothing is uploaded yet, so nothing is left on the machine.
            self.give_up_pending_return(record);
            self.forget_pending_return(&record.job_id);
            return Err(error);
        }
        if let Some(driver) = &self.job_wake_driver {
            driver
                .return_grants
                .lock()
                .expect("job return grants")
                .insert(record.job_id.clone(), machine.grant.clone());
        }
        Ok(())
    }

    /// The saved command keeps running while its reader reconnects: reattaches to the command the
    /// record names and waits for its end, so no file is accepted and the worker is not released
    /// while it still runs.
    async fn resume_remote_job(
        &self,
        record: &mut Record,
        output: &mut Output,
        cancelled: &mut watch::Receiver<bool>,
        reader: (ActiveJob, JobProgress),
    ) -> Result<JobResult, DaemonError> {
        let result = self
            .supervise_remote(record, output, cancelled, reader, None)
            .await;
        let was_cancelled = *cancelled.borrow();
        self.complete_remote_job(record, output, result, was_cancelled)
            .await
    }

    /// Saves the record of a job whose worker holds its command or files. Local storage can come
    /// back, so a failed save waits for it instead of giving the worker up; only a stop ends it.
    async fn save_held_record(
        &self,
        record: &Record,
        cancelled: &watch::Receiver<bool>,
    ) -> Result<(), DaemonError> {
        loop {
            match save_record(self, record) {
                Ok(()) => return Ok(()),
                Err(error) if *cancelled.borrow() => return Err(error),
                Err(error) => {
                    tracing::warn!(%error, job_id = %record.job_id, "job record not saved; retrying");
                    tokio::time::sleep(local_storage_retry()).await;
                }
            }
        }
    }

    /// Reaches the worker again after a restart or a kernel reload.
    async fn reconnect_worker(
        &self,
        record: &Record,
        room: String,
        cancelled: &watch::Receiver<bool>,
    ) -> Result<(Remote, Option<PendingReturn>), DaemonError> {
        let plan = if record.request.machine_only || record.request.target_directory().is_some() {
            None
        } else {
            Some(PendingReturn::load(self, &record.job_id)?)
        };
        let since = tokio::time::Instant::now();
        let grant = loop {
            match self.return_grant(record, plan.as_ref()).await {
                Ok(grant) => break grant,
                Err(error)
                    if *cancelled.borrow()
                        || since.elapsed() >= worker_patience()
                        || is_machine_removed_error(&error) =>
                {
                    return Err(error)
                }
                Err(error) => {
                    tracing::warn!(%error, "job worker not reachable after restart; retrying");
                    sleep_or_cancel(Duration::from_secs(2), cancelled).await;
                }
            }
        };
        if let Some(driver) = &self.job_wake_driver {
            driver
                .return_grants
                .lock()
                .expect("job return grants")
                .insert(record.job_id.clone(), grant.clone());
        }
        Ok((Remote::new(grant, room, record.job_id.clone()), plan))
    }

    /// Follows the command on the worker to its end, then brings its files home. While it is
    /// followed, a kernel reload can still transfer the reader to the next program.
    async fn supervise_remote(
        &self,
        record: &mut Record,
        output: &mut Output,
        cancelled: &mut watch::Receiver<bool>,
        (mut active, mut progress): (ActiveJob, JobProgress),
        worker: Option<(Remote, Option<PendingReturn>)>,
    ) -> Result<JobResult, DaemonError> {
        let RemoteStage::Running { room, exec_id } = record.remote.clone() else {
            return Err(ledger::error("The job has no running command to follow"));
        };
        let follow = async {
            let (remote, plan) = match worker {
                Some(worker) => worker,
                None => self.reconnect_worker(record, room, cancelled).await?,
            };
            let end = self
                .read_remote_command(record, &remote, &exec_id, output, cancelled, &mut progress)
                .await?;
            Ok::<_, DaemonError>((remote, plan, end))
        };
        let (remote, plan, end) = tokio::select! {
            biased;
            shutdown = active.shutdown() => {
                if matches!(shutdown, Shutdown::Reload) {
                    if let Err(error) = self.freeze_job(record, output, progress, None) {
                        tracing::warn!(%error, "remote job reader could not be transferred");
                    }
                }
                drop(active);
                // The wake and job receipt only settle in the successor.
                return std::future::pending().await;
            }
            end = follow => end?,
        };
        drop(active);
        let outcome = match end {
            RemoteCommandEnd::Finished(outcome) => outcome,
            RemoteCommandEnd::Uncollected(outcome) => {
                return uncollected_stop(self, record, output, outcome, false);
            }
        };
        note_failed_end(self, record, output, &outcome)?;
        let mut result = result_from_exit(record, outcome, progress.stopped);
        // The command's end is saved before any of its files are accepted.
        record.advance(StageEvent::End(result.outcome))?;
        let Some(plan) = plan else {
            record.advance(StageEvent::Home)?;
            return Ok(result);
        };

        record.state = "returning".into();
        self.save_held_record(record, cancelled).await?;
        match remote
            .return_files(&plan.root, record, &plan.base, &plan.uploaded)
            .await
        {
            Ok((files, conflicts)) => {
                result.files_back = files;
                result.conflicts = conflicts;
                record.advance(StageEvent::Home)?;
            }
            Err(error) => {
                let notice = format!(
                    "The command finished, but its files could not all be returned: {error}.\n"
                );
                if let Err(error) = output.push(self, &record.room_id, notice.as_bytes(), true) {
                    tracing::warn!(%error, job_id = %record.job_id, "remote job output not kept");
                }
                result.outcome = JobOutcome::OutsideEnd;
            }
        }
        Ok(result)
    }

    /// Reads the command's output page by page until it ends, keeping the cursor and the stop it
    /// asked for in `progress`, which a reload hands to the next program.
    async fn read_remote_command(
        &self,
        record: &mut Record,
        remote: &Remote,
        exec_id: &str,
        output: &mut Output,
        cancelled: &watch::Receiver<bool>,
        progress: &mut JobProgress,
    ) -> Result<RemoteCommandEnd, DaemonError> {
        let started = record
            .running_at_ms
            .unwrap_or_else(crate::session::unix_epoch_ms);
        let left = (started + record.request.timeout_s * 1000)
            .saturating_sub(crate::session::unix_epoch_ms());
        let deadline = tokio::time::Instant::now() + Duration::from_millis(left);
        let mut disconnected = None;
        let mut last_service_check = None;
        let mut last_samples = tokio::time::Instant::now() - Duration::from_secs(1);
        loop {
            if progress.stopped.is_none()
                && (*cancelled.borrow() || tokio::time::Instant::now() >= deadline)
            {
                let outcome = if *cancelled.borrow() {
                    JobOutcome::Cancelled
                } else {
                    JobOutcome::TimeLimit
                };
                if remote.cancel(exec_id).await.is_err() {
                    return Ok(RemoteCommandEnd::Uncollected(outcome));
                }
                progress.stopped = Some(outcome);
            }
            if last_samples.elapsed() >= Duration::from_secs(1) {
                let samples = self
                    .unless_held_machine_goes(record, remote.samples())
                    .await;
                match samples {
                    Err(error) if is_held_release(&error) => return Err(error),
                    Ok(mut samples) => {
                        for sample in &mut samples {
                            sample.owner =
                                crate::runtime::process_resources::SessionProcessOwner::Agent(
                                    record.agent_id.clone(),
                                );
                            sample.process.process_id =
                                format!("{}:{}", record.job_id, sample.process.process_id);
                            sample.placement = Some(crate::local::RemoteJobPlacement {
                                machine_label: record.machine_label.clone().unwrap_or_default(),
                                address: record.address.clone(),
                            });
                        }
                        if let Some(driver) = &self.job_wake_driver {
                            driver
                                .remote_samples
                                .lock()
                                .expect("remote job samples")
                                .insert(record.job_id.clone(), samples);
                        }
                        self.owned
                            .session_projection
                            .record_session_change(&record.room_id);
                    }
                    Err(_) => {}
                }
                last_samples = tokio::time::Instant::now();
            }
            match self
                .unless_held_machine_goes(record, remote.read(exec_id, progress.cursor))
                .await
            {
                Ok(page) => {
                    disconnected = None;
                    last_service_check = None;
                    if record.state == "reconnecting" {
                        record.state = "running".into();
                        self.save_held_record(record, cancelled).await?;
                    }
                    // Lost log lines are not worth the command or its files.
                    if let Err(error) = output.page(self, &record.room_id, &page) {
                        tracing::warn!(%error, job_id = %record.job_id, "remote job output not kept");
                    }
                    progress.cursor = page.next_cursor;
                    if let Some(outcome) = page.outcome {
                        return Ok(RemoteCommandEnd::Finished(outcome));
                    }
                }
                Err(error) => {
                    if let Some(outcome) = progress.stopped {
                        return Ok(RemoteCommandEnd::Uncollected(outcome));
                    }
                    if is_held_release(&error) {
                        return Err(error);
                    }
                    let since = disconnected.get_or_insert_with(tokio::time::Instant::now);
                    if since.elapsed() >= worker_patience() {
                        return Err(error);
                    }
                    if let Some(removed) = self
                        .remote_machine_removed(record, &mut last_service_check)
                        .await
                    {
                        return Err(removed);
                    }
                    record.state = "reconnecting".into();
                    self.save_held_record(record, cancelled).await?;
                    sleep_or_cancel(Duration::from_secs(2), cancelled).await;
                }
            }
        }
    }

    /// Checks whether the machine service already deleted or released this job's worker,
    /// so a cancelled/deleted machine settles immediately instead of reconnecting for `WORKER_PATIENCE`.
    async fn remote_machine_removed(
        &self,
        record: &Record,
        last_check: &mut Option<tokio::time::Instant>,
    ) -> Option<DaemonError> {
        if last_check.is_some_and(|checked| checked.elapsed() < worker_removal_check_interval()) {
            return None;
        }
        *last_check = Some(tokio::time::Instant::now());
        if let Some(allocation_ref) = record.allocation_ref.as_deref() {
            let state = self.job_compute_machine_removed(allocation_ref).await?;
            return Some(DaemonError::MachineRequest {
                code: "machine_released".into(),
                message: format!("The remote machine was {state}; stopping the job."),
            });
        }
        if matches!(
            record.request.machine,
            Some(JobMachineTarget::Allocation(_))
        ) {
            let release = self.held_job_release(record).await?;
            return Some(DaemonError::MachineRequest {
                code: "machine_released".into(),
                message: release.notice().trim().into(),
            });
        }
        None
    }
}

impl KernelRuntimeState {
    /// Awaits one request to a held machine's kernel. A machine that is released or deleted stops
    /// answering, and the request would wait out the gateway's deadline; so once the request has
    /// waited `WORKER_REMOVAL_CHECK_INTERVAL`, the machine service is asked at that interval whether
    /// the machine is going, and the request ends with the release when it is. A request that
    /// answers in time (every normal read) costs the service nothing, and a machine that is only
    /// out of reach keeps its request until the gateway gives up, as before. A job's own worker is
    /// not affected.
    async fn unless_held_machine_goes<T>(
        &self,
        record: &Record,
        request: impl std::future::Future<Output = Result<T, DaemonError>>,
    ) -> Result<T, DaemonError> {
        if !matches!(
            record.request.machine,
            Some(JobMachineTarget::Allocation(_))
        ) {
            return request.await;
        }
        let going = async {
            loop {
                tokio::time::sleep(worker_removal_check_interval()).await;
                if let Some(release) = self.held_job_release(record).await {
                    return release;
                }
            }
        };
        tokio::select! {
            answer = request => answer,
            release = going => Err(held_release_error(release)),
        }
    }
}

/// The held machine is being released or was: the job ends with the same error the reconnect
/// check gives (`remote_machine_removed`), so its release notice is said once
/// (`complete_remote_job`).
fn held_release_error(release: super::held::HeldRelease) -> DaemonError {
    DaemonError::MachineRequest {
        code: "machine_released".into(),
        message: release.notice().trim().into(),
    }
}

/// A request to the machine's kernel never answers with this code: only the machine service's
/// answer does, so the read loop ends at once instead of reconnecting.
fn is_held_release(error: &DaemonError) -> bool {
    matches!(error, DaemonError::MachineRequest { code, .. } if code == "machine_released")
}

fn is_machine_removed_error(error: &DaemonError) -> bool {
    matches!(error, DaemonError::MachineRequest { code, .. } if code == "machine_released")
        || crate::runtime::cloud_api_client::cloud_error_code(error) == Some("not_found")
}

async fn sleep_or_cancel(duration: Duration, cancelled: &watch::Receiver<bool>) {
    let mut stop = cancelled.clone();
    tokio::select! {
        _ = tokio::time::sleep(duration) => {}
        changed = stop.changed() => {
            if changed.is_err() {
                tokio::time::sleep(duration).await;
            }
        }
    }
}

enum RemoteCommandEnd {
    Finished(ExecOutcome),
    Uncollected(JobOutcome),
}

/// How often a held job tries its local storage again after a write failed.
fn local_storage_retry() -> Duration {
    Duration::from_millis(if chariox_kernel_base::is_test_harness() {
        100
    } else {
        2000
    })
}

/// How long a worker may stay out of reach, while its command runs, before it is stopped and reaped.
fn worker_patience() -> Duration {
    Duration::from_secs(if chariox_kernel_base::is_test_harness() {
        3
    } else {
        600
    })
}

/// How often a reconnecting job asks the machine service whether its worker was deleted.
fn worker_removal_check_interval() -> Duration {
    Duration::from_secs(if chariox_kernel_base::is_test_harness() {
        1
    } else {
        5
    })
}

pub const NAMED_COMMAND_MAY_RUN: &str = "The command may still run on the other machine. Reconnect to it and stop the command from its Room.\n";

fn kept_worker_notice(record: &Record) -> &'static str {
    if record.request.machine.is_some() {
        "If the machine is reachable, check this job with chariox.jobs.status to collect the remaining files. chariox.jobs.cancel gives them up.\n"
    } else {
        "The remote machine is kept so none are lost. Check this job with chariox.jobs.status to collect them; chariox.jobs.cancel gives them up. The machine is deleted once they are home, or when its lease ends.\n"
    }
}

pub fn command_input(
    request: &RunJobRequest,
    values: &BTreeMap<String, Zeroizing<String>>,
    job_id: &str,
) -> Result<Zeroizing<String>, DaemonError> {
    let environment: BTreeMap<_, _> = values
        .iter()
        .map(|(key, value)| (key, value.as_str()))
        .collect();
    let mut input = Zeroizing::new(
        serde_json::to_string(
            &serde_json::json!({"argv":validate(request)?,"env":environment,"job_id":job_id}),
        )
        .map_err(|_| ledger::error("Cannot prepare job environment"))?,
    );
    input.push('\n');
    if input.len() > crate::room_exec::CHUNK_BYTES {
        return Err(ledger::error(
            "Selected project environment exceeds the job input limit",
        ));
    }
    Ok(input)
}
fn is_capacity_failure(error: &DaemonError) -> bool {
    match error {
        DaemonError::MachineRequest { code, .. } if code == "control_plane_unavailable" => true,
        // The service's own refusal of an account at its machine limit reaches the kernel as a transport error.
        DaemonError::LocalTransport { .. } => {
            crate::runtime::cloud_api_client::cloud_error_code(error) == Some("capacity_exceeded")
        }
        DaemonError::RelayTransport { code, .. } | DaemonError::MachineRequest { code, .. } => {
            matches!(
                code.as_str(),
                "capacity_unavailable" | "limit_reached" | "out_of_capacity" | "boot_failed"
            )
        }
        _ => false,
    }
}
/// The service's own error code behind a failed job acquisition. A 429, 500 or 503 may have
/// committed a machine, so the acquisition ledger reports it as `acquisition_uncertain` and
/// keeps the service's text in its message; the job's cleanup fences the job reference before
/// the job waits locally, so no machine is left behind.
fn service_error_code(error: &DaemonError) -> Option<&str> {
    if let Some(code) = crate::runtime::cloud_api_client::cloud_error_code(error) {
        return Some(code);
    }
    let DaemonError::MachineRequest { code, message } = error else {
        return None;
    };
    if code != "acquisition_uncertain" {
        return None;
    }
    let behind = message.split_once("cloud_api_code=")?.1;
    let end = behind
        .find(|c: char| !(c.is_ascii_lowercase() || c == '_'))
        .unwrap_or(behind.len());
    Some(&behind[..end])
}
/// The sentence a job prints when it gets no ready machine and runs here instead.
fn local_fallback_notice(error: &DaemonError) -> Option<String> {
    if is_capacity_failure(error) {
        return Some("No remote machine free; waiting locally.\n".into());
    }
    if gave_up_machine(error) {
        return Some(format!("{error} Waiting locally instead.\n"));
    }
    let notice = match service_error_code(error)? {
        "rate_limited" => "Remote machines are rate limited right now; waiting locally.\n",
        "dependency_unavailable" => {
            "The remote machine service is unavailable right now; waiting locally.\n"
        }
        "internal_error" => "The remote machine service had an internal error; waiting locally.\n",
        _ => return None,
    };
    Some(notice.into())
}
/// The job had a machine and gave it up before it was ready: the person paid for it, so the Room
/// is told as well as the job's output.
fn gave_up_machine(error: &DaemonError) -> bool {
    matches!(error, DaemonError::MachineRequest { code, .. } if code == super::super::job_compute::JOB_MACHINE_NOT_READY)
}
pub fn cancelled_result(record: &Record) -> JobResult {
    let mut result = failed(record, String::new());
    result.outcome = JobOutcome::Cancelled;
    result
}
pub fn failed(record: &Record, message: String) -> JobResult {
    JobResult {
        exit_code: None,
        output_tail: message,
        log: String::new(),
        files_back: vec![],
        conflicts: vec![],
        ran_on: JobRanOn {
            machine: record
                .machine_label
                .clone()
                .unwrap_or_else(|| "this machine".into()),
            ip: record.address.clone(),
        },
        duration_ms: 0,
        outcome: if record.allocation_ref.is_some() {
            JobOutcome::MachineLost
        } else {
            JobOutcome::OutsideEnd
        },
    }
}
fn uncollected_stop(
    state: &KernelRuntimeState,
    record: &mut Record,
    output: &mut Output,
    outcome: JobOutcome,
    machine_going: bool,
) -> Result<JobResult, DaemonError> {
    // Only a command that was opened can still run on a held machine, and only while the machine
    // itself is not being released.
    let command_opened = matches!(record.remote, RemoteStage::Running { .. }) && !machine_going;
    state.give_up_pending_return(record);
    let notice = if outcome == JobOutcome::TimeLimit {
        "Time limit reached. Command output is partial and returned files are unavailable.\n"
    } else {
        "Job cancelled. Command output is partial and returned files are unavailable.\n"
    };
    output.notice(state, &record.room_id, notice)?;
    if record.request.machine.is_some() && command_opened {
        output.notice(state, &record.room_id, NAMED_COMMAND_MAY_RUN)?;
    }
    let mut result = failed(record, String::new());
    result.outcome = outcome;
    Ok(result)
}
/// A command that ended without an exit status says why in its output, so the job never ends
/// with no exit code and no reason.
pub fn note_failed_end(
    state: &KernelRuntimeState,
    record: &Record,
    output: &mut Output,
    exit: &ExecOutcome,
) -> Result<(), DaemonError> {
    if let Some(notice) = failed_end_notice(exit) {
        output.notice(state, &record.room_id, &notice)?;
    }
    Ok(())
}
pub fn failed_end_notice(exit: &ExecOutcome) -> Option<String> {
    match exit {
        ExecOutcome::Failed { message } => Some(format!(
            "The command ended without an exit status: {message}\n"
        )),
        _ => None,
    }
}
pub fn result_from_exit(
    record: &Record,
    exit: ExecOutcome,
    stopped: Option<JobOutcome>,
) -> JobResult {
    let mut result = failed(record, String::new());
    let signaled = matches!(&exit, ExecOutcome::Signaled { .. });
    let memory_limited = matches!(&exit, ExecOutcome::MemoryLimit { .. });
    result.exit_code = match exit {
        ExecOutcome::Exited { code } => Some(code),
        ExecOutcome::Signaled { signal } => Some(128 + signal),
        ExecOutcome::MemoryLimit { .. } => Some(137),
        ExecOutcome::Failed { .. } | ExecOutcome::TimedOut { .. } => None,
    };
    result.outcome = stopped.unwrap_or(if memory_limited {
        JobOutcome::MemoryLimit
    } else if result.exit_code.is_some() && !signaled {
        JobOutcome::Completed
    } else {
        JobOutcome::OutsideEnd
    });
    result
}
