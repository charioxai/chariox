use super::*;

impl KernelRuntimeState {
    pub async fn dispatch_job_tool(
        &self,
        run: Option<&crate::provider::RuntimeProviderRun>,
        name: &str,
        args: &serde_json::Value,
        task: &AgentTaskExecution,
    ) -> Result<serde_json::Value, DaemonError> {
        let driver = self.job_driver()?;
        if name == "chariox.jobs.list" {
            return Ok(self.own_job_list(task));
        }
        if name != "chariox.jobs.run" {
            let id = args["job_id"]
                .as_str()
                .ok_or_else(|| ledger::error("job_id required"))?;
            let mut record = match driver.own(id, task) {
                Ok(record) => record,
                // TL6: a parent reads the status and output of its descendants' jobs, such as one
                // the limit of a sub-agent cancelled. Cancel and collection stay with the owner.
                Err(error) if name == "chariox.jobs.status" => {
                    return self.ancestor_job_status(driver, id, task)?.ok_or(error);
                }
                Err(error) => return Err(error),
            };
            let mut collection_error = None;
            let mut release_notice = None;
            if record.state == "finished" && !record.deleted {
                match self.held_job_release(&record).await {
                    Some(release @ super::held::HeldRelease::Deleted) => {
                        self.mark_held_job_deleted(&mut record);
                        if let Some(result) = &mut record.result {
                            result.output_tail.push_str(release.notice());
                        }
                        driver.save(&record)?;
                    }
                    Some(release @ super::held::HeldRelease::Deleting) => {
                        release_notice = Some(release.notice().trim_end());
                    }
                    None => {}
                }
            }

            // Whatever placement the job ended with, a saved allocation receipt keeps its
            // cleanup owed until the service confirms the deletion.
            if record.state == "finished"
                && record.has_remote_trace()
                && !record.deleted
                && release_notice.is_none()
            {
                match record.remote {
                    RemoteStage::Finished { .. } if name == "chariox.jobs.cancel" => {
                        self.give_up_pending_return(&mut record);
                        driver.save(&record)?;
                    }
                    RemoteStage::Finished { .. } => {
                        match tokio::time::timeout(
                            Duration::from_secs(120),
                            self.collect_pending_return(&mut record),
                        )
                        .await
                        {
                            Ok(Ok(())) => {}
                            Ok(Err(error)) => collection_error = Some(error.to_string()),
                            Err(_) => {
                                collection_error = Some("Collecting the files timed out".into())
                            }
                        }
                    }
                    _ => {}
                }
                // Retries the removal of the workspace a held machine still keeps for the job.
                if record.request.machine.is_some() && !record.remote.holds_worker() {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(30), self.settle_or_warn(&record))
                            .await;
                }
                if let (Some(allocation), Some(revision), false) = (
                    &record.allocation_ref,
                    &record.capability_revision,
                    record.remote.holds_worker(),
                ) {
                    // Status stays responsive while the service is unavailable;
                    // repeated reads can reconcile a confirmed deletion later.
                    if matches!(
                        tokio::time::timeout(
                            Duration::from_secs(3),
                            self.job_compute_release_ref(allocation, revision)
                        )
                        .await,
                        Ok(Ok(()))
                    ) {
                        record.deleted = true;
                        driver.save(&record)?;
                    }
                }
            }
            if name == "chariox.jobs.cancel" && record.result.is_none() {
                driver
                    .cancel_causes
                    .lock()
                    .expect("job cancel causes")
                    .entry(record.job_id.clone())
                    .or_insert(CancelCause::Agent);
                let wake = self
                    .owned
                    .durable_state_store
                    .agent_wake(&record.wake_id)?
                    .ok_or_else(|| ledger::error("job completion source missing"))?;
                self.cancel_agent_wake(&wake, &task.task_id, Some(&task.prompt_id))
                    .await?;
            }
            let mut value = self.job_response(driver.read(id)?)?;
            if let Some(error) = collection_error {
                value["return_error"] = error.into();
            }
            if let Some(notice) = release_notice {
                value["machine_status"] = notice.into();
            }
            return Ok(value);
        }
        let mut request = parse_request(args)?;
        let wake = new_job_wake(task, &request)?;
        let Some(run) = run else {
            return self.start_placed_job(task, wake, request).await;
        };
        let run = self.job_build_run(run.id())?;
        let machine = match &mut request.machine {
            Some(JobMachineTarget::Allocation(allocation)) => {
                Some(self.held_machine_for_run(&run, allocation).await?)
            }
            Some(JobMachineTarget::Enrolled { kernel, .. }) => {
                self.check_enrolled_job_agent(&task.agent_id, kernel)?;
                let harness = self
                    .agent_harness_name(&task.room_id, &task.agent_id)
                    .unwrap_or_else(|| "Chariox".into());
                let machine = self.enrolled_job_machine(kernel, &harness).await?;
                *kernel = machine.kernel_id.clone();
                Some(machine)
            }
            None => None,
        };
        let (workspace, cwd) = job_workspace(&run, &request)?;
        self.approve_agent_process(&run, &wake, &cwd, &task.prompt_id)
            .await?;
        self.authorize_current_external_command()?;
        let mut record = Record::new(&wake, request.clone(), workspace, cwd);
        record.agent_run_id = Some(run.id().to_string());
        record.for_a_guest = Some(self.starts_work_for_a_guest(&task.agent_id));
        let id = record.job_id.clone();
        if let Some(machine) = &machine {
            record.placement = JobPlacement::Remote;
            record.machine_label = Some(machine.machine_label.clone());
            record.address = machine.address.clone();
        }
        if let Some(reach) = machine
            .is_none()
            .then(|| self.reach_for_id(&format!("{}{}", super::reach::REACH_PREFIX, run.id())))
            .flatten()
        {
            if let Ok(Some(class)) = tokio::time::timeout(
                Duration::from_secs(3),
                self.job_compute_quote(&effective_needs(&record), &reach.origin()),
            )
            .await
            {
                record.estimated_minutes = self
                    .job_duration_estimate(&record)
                    .map(|duration| duration.saturating_add(59_999) / 60_000);
                record.estimate_micros = record
                    .estimated_minutes
                    .map(|minutes| class.rate_per_minute.amount_micros.saturating_mul(minutes));
                record.memory_mib = Some(class.usable_memory_mib);
                record.class_id = Some(class.class_id);
                record.rate_per_minute = Some(class.rate_per_minute);
                record.remote_available = true;
            }
        }
        let admission = crate::runtime::process_resources::LaunchAdmission::default();
        let busy = admission.would_wait(
            &format!("{}:placement", id),
            &wake.command,
            &record.cwd,
            u64::from(record.request.needs.memory_gib.unwrap_or(0)) * 1024 * 1024 * 1024,
        );
        let heavy = record.request.needs.memory_gib.is_some()
            || record.request.needs.cpus.is_some_and(|cpus| cpus > 1)
            || admission.is_heavy(&wake.command, &record.cwd);
        let remote = match self.effective_remote_jobs_policy(&record.room_id, &record.agent_id)? {
            crate::local::OffloadPolicy::Off => false,
            crate::local::OffloadPolicy::WhenBusy => busy,
            crate::local::OffloadPolicy::AlwaysHeavy => heavy,
        };
        if remote {
            record.placement = JobPlacement::Remote;
        }
        driver.save(&record)?;
        driver.pending.lock().expect("job pending").insert(
            wake.id.clone(),
            Pending {
                state: self.clone(),
                record,
            },
        );
        if let Err(error) = self.arm_wake_source(task, &wake) {
            driver.pending.lock().expect("job pending").remove(&wake.id);
            // A refused submission never became a job: unless a live wake still
            // carries it, its saved record goes, so it never stays Starting (row 234).
            let live = self
                .owned
                .durable_state_store
                .agent_wake(&wake.id)
                .map(|wake| wake.is_some_and(|wake| !wake.is_terminal()));
            if live.is_ok_and(|live| !live) {
                if let Err(cleanup) = driver.read(&id).and_then(|record| driver.remove(&record)) {
                    tracing::warn!(%cleanup, "could not remove a refused job's record");
                }
            }
            return Err(error);
        }
        self.refresh_wake_projection(&task.room_id);
        self.write_job_row(&id, task.provider_run_id.as_deref());
        self.wait_for_job(&id, request.wait_s).await
    }

    pub fn job_driver(&self) -> Result<&JobDriver, DaemonError> {
        self.job_wake_driver
            .as_deref()
            .ok_or_else(|| ledger::error("job service unavailable"))
    }

    pub fn job_build_run(
        &self,
        id: &str,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        self.watched_process_run(id)
            .map_err(|_| ledger::error(super::refusal::BUILD_TURN_REQUIRED))
    }

    pub async fn wait_for_job(
        &self,
        id: &str,
        wait_s: u64,
    ) -> Result<serde_json::Value, DaemonError> {
        let driver = self.job_driver()?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_s);
        loop {
            let record = driver.read(id)?;
            if record.state == "finished" || tokio::time::Instant::now() >= deadline {
                return self.job_response(record);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

fn validate_whole_positive_need(
    needs: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    unit: &str,
) -> Result<(), DaemonError> {
    let Some(value) = needs.get(field) else {
        return Ok(());
    };
    if value.is_null() {
        return Ok(());
    }
    let valid_u32 = value
        .as_u64()
        .is_some_and(|n| n >= 1 && u32::try_from(n).is_ok());
    if !valid_u32 {
        return Err(ledger::error(format!(
            "Invalid job request: needs.{field} must be a positive whole integer ({unit}, at least 1)"
        )));
    }
    Ok(())
}

pub fn parse_request(args: &serde_json::Value) -> Result<RunJobRequest, DaemonError> {
    let mut arguments = args.clone();
    let object = arguments
        .as_object_mut()
        .ok_or_else(|| ledger::error("job arguments must be an object"))?;
    object.remove("work_id");
    object.remove("origin_prompt_id");
    if let Some(needs) = object.get("needs").and_then(serde_json::Value::as_object) {
        validate_whole_positive_need(needs, "memory_gib", "whole GiB")?;
        validate_whole_positive_need(needs, "cpus", "whole CPUs")?;
    }
    serde_json::from_value(arguments)
        .map_err(|error| ledger::error(format!("Invalid job request: {error}")))
}

pub fn new_job_wake(
    task: &AgentTaskExecution,
    request: &RunJobRequest,
) -> Result<AgentWake, DaemonError> {
    let command = validate(request)?;
    let mut wake = super::super::tool_dispatch::agent_wakes::new_wake(
        task,
        KIND,
        super::super::agent_process_output::sanitize(
            crate::runtime::process_resources::command_line(&command).as_bytes(),
        )
        .chars()
        .take(200)
        .collect(),
        crate::session::unix_epoch_ms(),
    );
    wake.state = "starting".into();
    wake.command = command;
    wake.detail = serde_json::json!({"job_id": format!("job-{:032x}", rand::random::<u128>())});
    Ok(wake)
}

pub fn job_workspace(
    run: &crate::provider::RuntimeProviderRun,
    request: &RunJobRequest,
) -> Result<(PathBuf, PathBuf), DaemonError> {
    let workspace = super::super::agent_process_watch::workspace_cwd(run, None)?;
    if let Some(directory) = request.target_directory() {
        let cwd = Path::new(directory).join(request.cwd.as_deref().unwrap_or(""));
        return Ok((workspace, cwd));
    }
    let Some(directory) = &request.cwd else {
        return Ok((workspace.clone(), workspace));
    };
    let cwd = workspace
        .join(directory)
        .canonicalize()
        .ok()
        .filter(|path| path.is_dir() && path.starts_with(&workspace))
        .ok_or_else(|| {
            ledger::error(format!(
                "Job directory `{directory}` must be an existing directory inside the agent's workspace `{}`",
                workspace.display()
            ))
        })?;
    Ok((workspace, cwd))
}

pub fn validate(request: &RunJobRequest) -> Result<Vec<String>, DaemonError> {
    if request.wait_s > 600 || request.timeout_s == 0 || request.timeout_s > 86_400 {
        return Err(ledger::error("wait_s must be 0-600 and timeout_s 1-86400"));
    }
    if request.needs.cpus == Some(0) || request.needs.memory_gib == Some(0) {
        return Err(ledger::error("Job resource needs must be positive"));
    }
    if request.machine_only {
        if request.machine.is_none() {
            return Err(ledger::error("machine_only requires a named machine"));
        }
        if !request.outputs.is_empty()
            || (request.cwd.is_some() && request.target_directory().is_none())
        {
            return Err(ledger::error(
                "machine_only leaves files on the machine. Omit outputs and pass cwd only with a target directory.",
            ));
        }
    }
    if let Some(cwd) = request
        .cwd
        .as_deref()
        .filter(|cwd| request.target_directory().is_some() || !Path::new(cwd).is_absolute())
    {
        crate::jobs::relative(cwd)?;
    }
    for output in &request.outputs {
        crate::jobs::relative(output)?;
    }
    match &request.machine {
        Some(JobMachineTarget::Allocation(allocation))
            if allocation.is_empty()
                || allocation.len() > 200
                || allocation
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control()) =>
        {
            return Err(ledger::error(
                "Use the allocation_ref chariox.machines.acquire returned.",
            ));
        }
        Some(JobMachineTarget::Enrolled { kernel, .. })
            if kernel.trim().is_empty()
                || kernel.len() > 200
                || kernel.chars().any(char::is_control) =>
        {
            return Err(ledger::error(
                "Name the enrolled machine by kernel ID or name.",
            ));
        }
        _ => {}
    }
    if let Some(directory) = request.target_directory() {
        if !Path::new(directory).is_absolute() || directory.contains('\0') {
            return Err(ledger::error(
                "Use an absolute directory on the enrolled machine.",
            ));
        }
        if !request.outputs.is_empty() {
            return Err(ledger::error(
                "Jobs in an existing machine directory leave their files there. Use chariox.files.copy to bring them back.",
            ));
        }
    }
    if request.env.len() > 128
        || request.env.iter().any(|name| {
            name.is_empty()
                || name.len() > 200
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || name.as_bytes()[0].is_ascii_digit()
        })
    {
        return Err(ledger::error("env accepts project environment names only"));
    }
    let command = match &request.command {
        crate::local::JobCommand::Argv(argv) => argv.clone(),
        crate::local::JobCommand::Shell(line) => vec!["/bin/sh".into(), "-lc".into(), line.clone()],
    };
    if !crate::room_exec::validate_command_argv(&command) {
        return Err(ledger::error(format!(
            "command requires 1-{} arguments, each at most {} bytes and {} bytes total",
            crate::room_exec::MAX_COMMAND_ARGS,
            crate::room_exec::MAX_COMMAND_ARG_BYTES,
            crate::room_exec::MAX_COMMAND_TOTAL_BYTES,
        )));
    }
    Ok(command)
}

#[cfg(test)]
mod request_boundary_tests {
    use super::parse_request;

    #[test]
    fn fractional_or_non_positive_memory_gib_and_cpus_are_refused_with_plain_field_errors() {
        for bad in [
            serde_json::json!(0.125),
            serde_json::json!(1.5),
            serde_json::json!(0),
            serde_json::json!(-2),
            serde_json::json!("4"),
        ] {
            let err = parse_request(&serde_json::json!({
                "command": ["/bin/true"],
                "needs": { "memory_gib": bad }
            }))
            .expect_err("invalid memory_gib must be refused")
            .to_string();
            assert!(err.contains("needs.memory_gib"), "{err}");
            assert!(err.contains("whole GiB"), "{err}");
            assert!(!err.contains("expected u32"), "{err}");
        }

        let cpus_err = parse_request(&serde_json::json!({
            "command": ["/bin/true"],
            "needs": { "cpus": 1.5 }
        }))
        .expect_err("fractional cpus must be refused")
        .to_string();
        assert!(cpus_err.contains("needs.cpus"), "{cpus_err}");
        assert!(cpus_err.contains("whole CPUs"), "{cpus_err}");
        assert!(!cpus_err.contains("expected u32"), "{cpus_err}");
    }

    #[test]
    fn whole_positive_memory_gib_and_cpus_parse_normally() {
        let parsed = parse_request(&serde_json::json!({
            "command": ["/bin/true"],
            "needs": { "memory_gib": 4, "cpus": 2 }
        }))
        .expect("whole positive needs parse");
        assert_eq!(parsed.needs.memory_gib, Some(4));
        assert_eq!(parsed.needs.cpus, Some(2));
    }
}
