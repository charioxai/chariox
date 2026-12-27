use super::*;

impl KernelRuntimeState {
    pub fn session_jobs(&self, room: &str) -> Vec<crate::local::JobView> {
        let mut jobs: Vec<_> = summary::read_session_view(self, room)
            .into_iter()
            .map(|summary| summary.view)
            .collect();
        jobs.sort_by(|a, b| (a.started_at_ms, &a.job_id).cmp(&(b.started_at_ms, &b.job_id)));
        jobs
    }

    /// Only live (queued, starting, running) jobs of `room`, reading `jobs/live/` alone.
    pub fn live_session_jobs(&self, room: &str) -> Vec<crate::local::JobView> {
        let mut jobs: Vec<_> = summary::read_live(self, room)
            .into_iter()
            .map(|summary| summary.view)
            .collect();
        jobs.sort_by(|a, b| (a.started_at_ms, &a.job_id).cmp(&(b.started_at_ms, &b.job_id)));
        jobs
    }

    /// Only live jobs of one `agent` in `room`, reading `jobs/live/` alone.
    pub fn live_session_jobs_for_agent(
        &self,
        room: &str,
        agent: &str,
    ) -> Vec<crate::local::JobView> {
        let mut jobs: Vec<_> = summary::read_live_for_agent(self, room, agent)
            .into_iter()
            .map(|summary| summary.view)
            .collect();
        jobs.sort_by(|a, b| (a.started_at_ms, &a.job_id).cmp(&(b.started_at_ms, &b.job_id)));
        jobs
    }

    pub fn queued_job_processes(
        &self,
        room: &str,
    ) -> Vec<crate::runtime::process_resources::SessionProcess> {
        self.held_job_processes(room, &summary::read_live(self, room))
    }

    /// The held launches among `headers`, built from the headers and the launches alone: no job body
    /// is opened, so a job that finishes meanwhile is never read whole here.
    pub fn held_job_processes(
        &self,
        room: &str,
        headers: &[summary::Summary],
    ) -> Vec<crate::runtime::process_resources::SessionProcess> {
        use crate::runtime::process_resources::{
            ProcessSample, SessionProcess, SessionProcessOwner, SessionProcessState, Waiting,
        };
        let Some(driver) = &self.job_wake_driver else {
            return vec![];
        };
        let execs = self.owned.room_execs.list(room);
        let now = crate::session::unix_epoch_ms();
        let mut rows = vec![];
        let mut live: Vec<_> = headers
            .iter()
            .filter(|header| {
                let job = &header.view;
                job.result.is_none() && job.state != "finished" && job.read_error.is_none()
            })
            .collect();
        live.sort_by_key(|header| header.view.started_at_ms);
        for header in live {
            let job = &header.view;
            if let Some(samples) = driver
                .remote_samples
                .lock()
                .expect("remote job samples")
                .get(&job.job_id)
            {
                rows.extend(samples.clone());
            }
            let Some(exec) = header
                .live_exec()
                .and_then(|id| execs.iter().find(|exec| exec.exec_id == id))
            else {
                continue;
            };
            let crate::room_exec::ExecState::Queued { wait } = &exec.state else {
                continue;
            };
            if job.placement != JobPlacement::Local {
                continue;
            }
            let position = rows
                .iter()
                .filter(|row| matches!(row.state, SessionProcessState::Held(_)))
                .count() as u32
                + 1;
            rows.push(SessionProcess {
                owner: SessionProcessOwner::Agent(job.agent_id.clone()),
                process: ProcessSample {
                    process_id: job.job_id.clone(),
                    pid: 0,
                    command: exec.command_line.clone(),
                    resident_set_bytes: 0,
                    cpu_millis: 0,
                    disk_io_bytes: None,
                    disk_written_bytes: None,
                    deleted_open_bytes: 0,
                    outlived: false,
                    sampled_at_ms: now,
                    age_ms: now.saturating_sub(job.started_at_ms),
                },
                state: SessionProcessState::Held(Waiting {
                    reason: wait.reason,
                    position,
                    need_bytes: wait.need_bytes,
                    free_bytes: wait.free_bytes,
                    command_line: exec.command_line.clone(),
                    cwd: Some(header.cwd.to_string_lossy().into_owned()),
                    since_ms: job.started_at_ms,
                }),
                remote_available: header.remote_available,
                remote_refusal: header.remote_refusal.clone(),
                estimate: job
                    .rate_per_minute
                    .clone()
                    .map(|rate| crate::local::RemoteJobEstimate {
                        amount_micros: job.estimate_micros.unwrap_or(rate.amount_micros),
                        currency: rate.currency,
                        kind: if job.estimate_micros.is_some() {
                            "estimate"
                        } else {
                            "per_minute"
                        }
                        .into(),
                        memory_mib: header.memory_mib,
                        minutes: header.estimated_minutes,
                    }),
                placement: None,
            });
        }
        rows
    }

    pub fn job_duration_estimate(&self, record: &Record) -> Option<u64> {
        let command_hash = summary::command_hash(&record.request.command);
        let mut durations: Vec<_> = summary::read_session_view(self, &record.room_id)
            .into_iter()
            .filter(|previous| previous.matches(record, &command_hash))
            .filter_map(|previous| {
                previous
                    .view
                    .result
                    .filter(|result| {
                        result.outcome == JobOutcome::Completed && result.exit_code == Some(0)
                    })
                    .map(|result| (previous.view.started_at_ms, result.duration_ms))
            })
            .collect();
        if durations.len() < 2 {
            return None;
        }
        durations.sort_unstable_by_key(|(started, _)| *started);
        let previous = durations[durations.len() - 2].1;
        let latest = durations[durations.len() - 1].1;
        if previous.max(latest) > previous.min(latest).saturating_mul(3) / 2 {
            return None;
        }
        Some(previous.saturating_add(latest) / 2)
    }
}

pub fn effective_needs(record: &Record) -> crate::local::JobNeeds {
    let mut needs = record.request.needs.clone();
    if needs.memory_gib.is_none() {
        let command = validate(&record.request).unwrap_or_default();
        needs.memory_gib = crate::runtime::process_resources::LaunchAdmission::default()
            .expected_memory(&command, &record.cwd)
            .map(|bytes| {
                bytes
                    .saturating_mul(5)
                    .div_ceil(4 * 1024 * 1024 * 1024)
                    .min(u64::from(u32::MAX)) as u32
            });
    }
    needs
}
