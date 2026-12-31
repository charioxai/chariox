//! Row 819: scheduled jobs (launchd, cron, systemd timer) run under the service
//! manager rather than the approved agent's process tree. An already-covered agent
//! names a scheduled job with `chariox access cover --job <name>`; the kernel writes
//! a mode-0600 file bound to that grant or reach identity, stores only its SHA-256
//! digest, and revokes/unlinks it when the grant or run ends.
use super::*;
use crate::local::{CoverKernelAccessJobRequest, CoveredJob};
use crate::runtime::kernel_access::{sha256_token, CoveredJobRecord};
use crate::runtime::state::KernelRuntimeOwnedState;
use std::io::Write;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// The most scheduled jobs one grant or agent run may cover.
pub const MAX_COVERED_JOBS: usize = 16;

const MAX_JOB_NAME_CHARS: usize = 128;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static BEFORE_REACH_JOB_RECHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        Default::default();
}

pub fn remove_job_files(jobs: &[CoveredJobRecord]) {
    for job in jobs {
        let _ = std::fs::remove_file(&job.file);
    }
}

pub fn parse_recorded_job(value: &serde_json::Value) -> Option<CoveredJobRecord> {
    let job_id = value.get("job_id")?.as_str()?.to_owned();
    let name = value.get("name")?.as_str()?.to_owned();
    let sha256 = decode_hex_32(value.get("sha256")?.as_str()?)?;
    let file = PathBuf::from(value.get("path")?.as_str()?);
    Some(CoveredJobRecord {
        job_id,
        name,
        sha256,
        file,
    })
}

fn validate_job_name(raw: &str) -> Result<String, DaemonError> {
    let name = raw.trim();
    if name.is_empty()
        || name.chars().count() > MAX_JOB_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(Refusal::CoverJobName.error());
    }
    Ok(name.to_owned())
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex_32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[index * 2])?;
        let lo = hex_nibble(bytes[index * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn write_job_access_file(root: &Path, job_id: &str) -> Result<(PathBuf, [u8; 32]), DaemonError> {
    let dir = root.join("access-jobs");
    std::fs::create_dir_all(&dir)
        .map_err(|err| error(format!("could not create scheduled job access dir: {err}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|err| error(format!("could not secure scheduled job access dir: {err}")))?;
    }
    let secret_bytes: [u8; 32] = rand::random();
    let token = Zeroizing::new(encode_hex(&secret_bytes));
    let digest = sha256_token(&token);
    let final_path = dir.join(format!("{job_id}.access"));
    let temp_path = dir.join(format!(
        "{job_id}.access.tmp.{:016x}",
        rand::random::<u64>()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_CLOEXEC);
    }
    let write_result = (|| -> std::io::Result<()> {
        let mut file = options.open(&temp_path)?;
        file.write_all(token.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp_path, &final_path)?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error(format!(
            "could not write scheduled job access file: {err}"
        )));
    }
    Ok((final_path, digest))
}

impl KernelRuntimeState {
    /// Covers a named scheduled job under the grant or owner's-agent reach that
    /// already covers `peer` by OS ancestry. Refuses callers without OS-verified
    /// coverage (a covered job cannot recursively mint another job).
    pub fn cover_kernel_access_job(
        &self,
        peer: &ProcessIdentity,
        bound: Option<&str>,
        request: &CoverKernelAccessJobRequest,
    ) -> Result<(String, CoveredJob), DaemonError> {
        let name = validate_job_name(&request.name)?;
        let grant = self
            .access_grants_for(peer)
            .map_err(Refusal::error)?
            .into_iter()
            .find(|grant| bound.is_none_or(|id| id == grant.summary.grant_id))
            .map(|grant| grant.summary.grant_id);
        if grant.is_none() && bound.is_none_or(|id| id.starts_with(super::reach::REACH_PREFIX)) {
            if let Ok(reach) = self.reach_for_peer(peer) {
                if bound.is_none_or(|id| id == reach.id) {
                    let job = self.cover_reach_job(&reach.run_id, &name)?;
                    return Ok((reach.id, job));
                }
            }
        }
        let grant_id = grant.ok_or_else(|| {
            match self.access_end_for(peer) {
                Some(ended) => ended,
                None if bound.is_some() => Refusal::Ended,
                None => Refusal::NotCovered,
            }
            .error()
        })?;
        {
            let state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            let live = state
                .grants
                .get(&grant_id)
                .ok_or_else(|| Refusal::Ended.error())?;
            if let Some(existing) = live
                .covered_jobs
                .iter()
                .find(|job| job.name == name && job.file.is_file())
            {
                return Ok((grant_id, existing.to_wire()));
            }
            let others = live
                .covered_jobs
                .iter()
                .filter(|job| job.name != name)
                .count();
            if others >= MAX_COVERED_JOBS {
                return Err(Refusal::CoverJobLimit.error());
            }
        }
        let job_id = format!("job-{:016x}", rand::random::<u64>());
        let root = self
            .owned
            .config_projection
            .snapshot()
            .private_runtime_state_root();
        let (file, sha256) = write_job_access_file(&root, &job_id)?;
        let record = CoveredJobRecord {
            job_id,
            name: name.clone(),
            sha256,
            file,
        };
        let mut stale_files = Vec::new();
        let outcome = {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            let Some(live) = state.grants.get_mut(&grant_id) else {
                drop(state);
                let _ = std::fs::remove_file(&record.file);
                return Err(Refusal::Ended.error());
            };
            if let Some(existing) = live
                .covered_jobs
                .iter()
                .find(|job| job.name == name && job.file.is_file())
                .cloned()
            {
                drop(state);
                let _ = std::fs::remove_file(&record.file);
                return Ok((grant_id, existing.to_wire()));
            }
            let others = live
                .covered_jobs
                .iter()
                .filter(|job| job.name != name)
                .count();
            if others >= MAX_COVERED_JOBS {
                drop(state);
                let _ = std::fs::remove_file(&record.file);
                return Err(Refusal::CoverJobLimit.error());
            }
            let audit = self.audit_job_cover(&live.summary, &record, "job_covered", None);
            if let Err(err) = audit {
                drop(state);
                let _ = std::fs::remove_file(&record.file);
                return Err(err);
            }
            let summary = live.summary.clone();
            let replaced: Vec<_> = live
                .covered_jobs
                .iter()
                .filter(|job| job.name == name)
                .cloned()
                .collect();
            live.covered_jobs.retain(|job| job.name != name);
            live.covered_jobs.push(record.clone());
            for old in &replaced {
                stale_files.push(old.clone());
            }
            state.remember_ended_jobs(&replaced, Refusal::EndedRevoked);
            Ok((summary, replaced))
        };
        let (summary, replaced) = outcome?;
        remove_job_files(&stale_files);
        for old in &replaced {
            let _ = self.audit_job_cover(&summary, old, "job_cover_ended", Some("replaced"));
        }
        Ok((grant_id, record.to_wire()))
    }

    fn cover_reach_job(&self, run_id: &str, name: &str) -> Result<CoveredJob, DaemonError> {
        {
            let state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            if let Some(jobs) = state.reach_covered_jobs.get(run_id) {
                if let Some(existing) = jobs
                    .iter()
                    .find(|job| job.name == name && job.file.is_file())
                {
                    return Ok(existing.to_wire());
                }
                let others = jobs.iter().filter(|job| job.name != name).count();
                if others >= MAX_COVERED_JOBS {
                    return Err(Refusal::CoverJobLimit.error());
                }
            }
        }
        let job_id = format!("job-{:016x}", rand::random::<u64>());
        let root = self
            .owned
            .config_projection
            .snapshot()
            .private_runtime_state_root();
        let (file, sha256) = write_job_access_file(&root, &job_id)?;
        let record = CoveredJobRecord {
            job_id,
            name: name.to_owned(),
            sha256,
            file,
        };
        if self.reach_caller_for_run(run_id).is_err() {
            let _ = std::fs::remove_file(&record.file);
            return Err(Refusal::Ended.error());
        }
        let replaced = {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            let jobs = state
                .reach_covered_jobs
                .entry(run_id.to_owned())
                .or_default();
            if let Some(existing) = jobs
                .iter()
                .find(|job| job.name == name && job.file.is_file())
                .cloned()
            {
                drop(state);
                let _ = std::fs::remove_file(&record.file);
                return Ok(existing.to_wire());
            }
            let others = jobs.iter().filter(|job| job.name != name).count();
            if others >= MAX_COVERED_JOBS {
                drop(state);
                let _ = std::fs::remove_file(&record.file);
                return Err(Refusal::CoverJobLimit.error());
            }
            let replaced: Vec<_> = jobs
                .iter()
                .filter(|job| job.name == name)
                .cloned()
                .collect();
            jobs.retain(|job| job.name != name);
            jobs.push(record.clone());
            state.remember_ended_jobs(&replaced, Refusal::EndedRevoked);
            replaced
        };
        remove_job_files(&replaced);
        #[cfg(any(test, feature = "test-support"))]
        BEFORE_REACH_JOB_RECHECK.with(|gate| {
            if let Some(gate) = gate.borrow_mut().take() {
                gate();
            }
        });
        if self.reach_caller_for_run(run_id).is_err() {
            self.retire_reach_covered_jobs(run_id, Refusal::EndedHolderExited);
            return Err(Refusal::Ended.error());
        }
        Ok(record.to_wire())
    }

    pub fn audit_job_cover(
        &self,
        grant: &KernelAccessGrant,
        job: &CoveredJobRecord,
        outcome: &str,
        reason: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.owned.durable_state_store.append_event(
            "kernel_access.grant",
            Some(grant.grant_id.clone()),
            serde_json::json!({
                "outcome": outcome,
                "grant": grant,
                "job": {
                    "job_id": job.job_id,
                    "name": job.name,
                    "sha256": encode_hex(&job.sha256),
                    "path": job.file.to_string_lossy(),
                },
                "reason": reason,
            }),
        )?;
        Ok(())
    }

    pub fn is_launched_by_kernel(&self, peer: &ProcessIdentity) -> Result<bool, Refusal> {
        let chain = match process::ancestry(peer) {
            Ok(chain) => chain,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(Refusal::Unconfirmed),
        };
        let (kernel, _) = process::inspect(std::process::id()).map_err(|_| Refusal::Unconfirmed)?;
        Ok(chain.contains(&kernel))
    }

    /// Resolves a covered scheduled job credential against live external grants.
    /// Requires same OS user (`SO_PEERCRED`) and a non-kernel-launched caller.
    pub fn access_grant_for_job_token(
        &self,
        peer: &ProcessIdentity,
        token: &str,
    ) -> Result<Option<(Grant, String)>, Refusal> {
        self.sweep_kernel_access();
        if self.is_launched_by_kernel(peer)? {
            return Ok(None);
        }
        let digest = sha256_token(token);
        let state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        for grant in state.grants.values() {
            if grant.holder.uid != peer.uid || grant.holder.gone() {
                continue;
            }
            if let Some(job) = grant
                .covered_jobs
                .iter()
                .find(|job| job.matches_digest(&digest))
            {
                return Ok(Some((grant.clone(), job.name.clone())));
            }
        }
        if let Some(refusal) = state.ended_job_refusal(&digest) {
            return Err(refusal);
        }
        Ok(None)
    }

    /// Resolves a covered scheduled job credential against live owner's-agent reach runs.
    pub fn reach_for_job_token(
        &self,
        peer: &ProcessIdentity,
        token: &str,
    ) -> Result<Option<(super::reach::ReachCaller, String)>, Refusal> {
        self.sweep_kernel_access();
        if self.is_launched_by_kernel(peer)? {
            return Ok(None);
        }
        let digest = sha256_token(token);
        let found = {
            let state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            let mut matched = None;
            for (run_id, jobs) in &state.reach_covered_jobs {
                if let Some(job) = jobs.iter().find(|job| job.matches_digest(&digest)) {
                    matched = Some((run_id.clone(), job.name.clone()));
                    break;
                }
            }
            match matched {
                Some(hit) => Some(Ok(hit)),
                None => state.ended_job_refusal(&digest).map(Err),
            }
        };
        match found {
            Some(Ok((run_id, job_name))) => match self.reach_caller_for_run(&run_id) {
                Ok(caller) => Ok(Some((caller, job_name))),
                Err(_) => {
                    self.retire_reach_covered_jobs(&run_id, Refusal::EndedHolderExited);
                    Err(Refusal::EndedHolderExited)
                }
            },
            Some(Err(refusal)) => Err(refusal),
            None => Ok(None),
        }
    }

    pub fn access_grant_live_with_job(
        &self,
        id: &str,
        peer: &ProcessIdentity,
        job_token: Option<&str>,
    ) -> bool {
        if self.access_grant_live(id, peer) {
            return true;
        }
        job_token.is_some_and(|token| {
            self.access_grant_for_job_token(peer, token)
                .is_ok_and(|found| found.is_some_and(|(grant, _)| grant.summary.grant_id == id))
        })
    }

    pub fn reach_peer_live_with_job(
        &self,
        id: &str,
        peer: &ProcessIdentity,
        job_token: Option<&str>,
    ) -> bool {
        if self.reach_peer_live(id, peer) {
            return true;
        }
        job_token.is_some_and(|token| {
            self.reach_for_job_token(peer, token)
                .is_ok_and(|found| found.is_some_and(|(reach, _)| reach.id == id))
        })
    }

    pub fn retire_reach_covered_jobs(&self, run_id: &str, refusal: Refusal) {
        let _ = self.owned.retire_reach_covered_jobs(run_id, refusal);
    }

    pub fn sweep_reach_covered_jobs(&self) {
        let run_ids: Vec<String> = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .reach_covered_jobs
            .keys()
            .cloned()
            .collect();
        for run_id in run_ids {
            if self.reach_caller_for_run(&run_id).is_err() {
                self.retire_reach_covered_jobs(&run_id, Refusal::EndedHolderExited);
            }
        }
    }
}

impl KernelRuntimeOwnedState {
    /// Retires every scheduled job covered by `run_id`, records its refusal digest,
    /// wakes in-flight gateway waits, and removes the on-disk job token files.
    pub(crate) fn retire_reach_covered_jobs(
        &self,
        run_id: &str,
        refusal: Refusal,
    ) -> Vec<CoveredJobRecord> {
        let removed = {
            let mut state = self.kernel_access.lock().expect("access state poisoned");
            let removed = state.reach_covered_jobs.remove(run_id).unwrap_or_default();
            state.remember_ended_jobs(&removed, refusal);
            if !removed.is_empty() {
                state.grant_ended.notify_waiters();
            }
            removed
        };
        remove_job_files(&removed);
        removed
    }
}
