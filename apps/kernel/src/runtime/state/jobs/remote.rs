//! Authenticated job transport reuses gateway requests and binary Room exec pipes.
use super::*;
use crate::local::*;
use crate::room_exec::gateway_placement::{create_target_room, GrantedSend};
use crate::room_exec::{ExecOutcome, ExecOutput, ExecStream};
use crate::runtime::kernel_gateway::forward_with_retry;
use sha2::{Digest, Sha256};
use std::io::Read;

/// A job's place on its machine: the home directory and the workspace root below it.
pub(super) struct Located {
    home: String,
    pub(super) root: String,
}

#[derive(Clone)]
pub(super) struct Remote {
    grant: Arc<dyn GrantedSend>,
    room: String,
    job_id: String,
}

enum ExecInputAttempt<T> {
    Accepted(T),
    Busy,
}

impl Remote {
    pub(super) fn new(grant: Arc<dyn GrantedSend>, room: String, job_id: String) -> Self {
        Self {
            grant,
            room,
            job_id,
        }
    }
    pub(super) fn room(&self) -> &str {
        &self.room
    }
    async fn call_raw(
        &self,
        suffix: &str,
        request: LocalDaemonRequest,
    ) -> Result<serde_json::Value, crate::runtime::kernel_gateway::GatewayError> {
        forward_with_retry(format!("job:{}:{suffix}", self.job_id), |id| {
            self.grant.send(id, &request)
        })
        .await
    }
    async fn call(
        &self,
        suffix: &str,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let answer = self.call_raw(suffix, request).await.map_err(|e| {
            ledger::error(format!(
                "Job machine request failed: {}",
                e.transport_error().message
            ))
        })?;
        serde_json::from_value(answer)
            .map_err(|_| ledger::error("Job machine returned an unreadable response"))
    }
    async fn operation(
        &self,
        suffix: &str,
        operation: RunCommandOperation,
    ) -> Result<RunCommandResult, DaemonError> {
        match self
            .call(
                suffix,
                LocalDaemonRequest::RunCommand(RunCommandRequest {
                    target: crate::local::CommandTarget::RoomWorkspace {
                        session_id: self.room.clone(),
                    },
                    acting_agent: None,
                    operation,
                }),
            )
            .await?
        {
            LocalDaemonResponse::RunCommand { result } => Ok(result),
            _ => Err(ledger::error("Job machine returned another operation")),
        }
    }
    async fn operation_checked(
        &self,
        suffix: &str,
        operation: RunCommandOperation,
    ) -> Result<ExecInputAttempt<RunCommandResult>, DaemonError> {
        let answer = match self
            .call_raw(
                suffix,
                LocalDaemonRequest::RunCommand(RunCommandRequest {
                    target: crate::local::CommandTarget::RoomWorkspace {
                        session_id: self.room.clone(),
                    },
                    acting_agent: None,
                    operation,
                }),
            )
            .await
        {
            Ok(answer) => answer,
            Err(error) if error.code() == "exec_input_busy" => return Ok(ExecInputAttempt::Busy),
            Err(error) => {
                return Err(ledger::error(format!(
                    "Job machine request failed: {}",
                    error.transport_error().message
                )))
            }
        };
        match serde_json::from_value(answer)
            .map_err(|_| ledger::error("Job machine returned an unreadable response"))?
        {
            LocalDaemonResponse::RunCommand { result } => Ok(ExecInputAttempt::Accepted(result)),
            _ => Err(ledger::error("Job machine returned another operation")),
        }
    }
    pub(super) async fn open(
        &self,
        command: Vec<String>,
        needs: Option<JobNeeds>,
        suffix: &str,
    ) -> Result<String, DaemonError> {
        let operation = match needs {
            Some(needs) => RunCommandOperation::ExecOpenJob {
                command: crate::jobs::wrap_command_for_wire(command),
                needs,
            },
            None => RunCommandOperation::ExecOpen {
                command,
                directory: None,
                timeout_ms: None,
                deadline_unix_ms: None,
                stdin_file: None,
            },
        };
        match self.operation(suffix, operation).await? {
            RunCommandResult::ExecOpened { exec_id } => Ok(exec_id),
            _ => Err(ledger::error("Job machine did not start the command")),
        }
    }
    pub(super) async fn write(
        &self,
        exec_id: &str,
        offset: u64,
        bytes: &[u8],
    ) -> Result<u64, DaemonError> {
        match self
            .operation(
                &format!("{exec_id}:input:{offset}"),
                RunCommandOperation::ExecWrite {
                    exec_id: exec_id.into(),
                    offset,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                },
            )
            .await?
        {
            RunCommandResult::ExecInput { next_offset } => Ok(next_offset),
            _ => Err(ledger::error("Job machine did not accept command input")),
        }
    }
    async fn write_attempt(
        &self,
        exec_id: &str,
        offset: u64,
        bytes: &[u8],
        attempt: u32,
    ) -> Result<ExecInputAttempt<u64>, DaemonError> {
        let suffix = if attempt == 0 {
            format!("{exec_id}:input:{offset}")
        } else {
            format!("{exec_id}:input:{offset}:retry:{attempt}")
        };
        match self
            .operation_checked(
                &suffix,
                RunCommandOperation::ExecWrite {
                    exec_id: exec_id.into(),
                    offset,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                },
            )
            .await?
        {
            ExecInputAttempt::Accepted(RunCommandResult::ExecInput { next_offset }) => {
                Ok(ExecInputAttempt::Accepted(next_offset))
            }
            ExecInputAttempt::Accepted(_) => {
                Err(ledger::error("Job machine did not accept command input"))
            }
            ExecInputAttempt::Busy => Ok(ExecInputAttempt::Busy),
        }
    }
    pub(super) async fn close_stdin(&self, exec_id: &str, offset: u64) -> Result<(), DaemonError> {
        match self
            .operation(
                &format!("{exec_id}:stdin-close"),
                RunCommandOperation::ExecStdinClose {
                    exec_id: exec_id.into(),
                    offset,
                },
            )
            .await?
        {
            RunCommandResult::ExecInput { .. } => Ok(()),
            _ => Err(ledger::error("Job machine did not close command input")),
        }
    }
    async fn close_stdin_attempt(
        &self,
        exec_id: &str,
        offset: u64,
        attempt: u32,
    ) -> Result<ExecInputAttempt<()>, DaemonError> {
        let suffix = if attempt == 0 {
            format!("{exec_id}:stdin-close")
        } else {
            format!("{exec_id}:stdin-close:retry:{attempt}")
        };
        match self
            .operation_checked(
                &suffix,
                RunCommandOperation::ExecStdinClose {
                    exec_id: exec_id.into(),
                    offset,
                },
            )
            .await?
        {
            ExecInputAttempt::Accepted(RunCommandResult::ExecInput { .. }) => {
                Ok(ExecInputAttempt::Accepted(()))
            }
            ExecInputAttempt::Accepted(_) => {
                Err(ledger::error("Job machine did not close command input"))
            }
            ExecInputAttempt::Busy => Ok(ExecInputAttempt::Busy),
        }
    }
    pub(super) async fn read(&self, exec_id: &str, cursor: u64) -> Result<ExecOutput, DaemonError> {
        match self
            .operation(
                &format!("{exec_id}:read:{cursor}:{:016x}", rand::random::<u64>()),
                RunCommandOperation::ExecRead {
                    exec_id: exec_id.into(),
                    after_cursor: cursor,
                    wait_ms: 250,
                },
            )
            .await?
        {
            RunCommandResult::ExecOutput { output } => Ok(output),
            _ => Err(ledger::error("Job machine did not return command output")),
        }
    }
    pub(super) async fn samples(
        &self,
    ) -> Result<Vec<crate::runtime::process_resources::SessionProcess>, DaemonError> {
        match self
            .call(
                &format!("health:{}", crate::session::unix_epoch_ms() / 1000),
                LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
                    session_id: self.room.clone(),
                }),
            )
            .await?
        {
            LocalDaemonResponse::SessionState { processes, .. } => Ok(processes),
            _ => Err(ledger::error(
                "Job machine did not return its process samples",
            )),
        }
    }

    pub(super) async fn cancel(&self, exec_id: &str) -> Result<(), DaemonError> {
        self.operation(
            &format!("{exec_id}:cancel"),
            RunCommandOperation::ExecCancel {
                exec_id: exec_id.into(),
            },
        )
        .await
        .map(|_| ())
    }
    async fn utility(&self, command: Vec<String>, suffix: &str) -> Result<(), DaemonError> {
        let id = self.open(command, None, suffix).await?;
        self.close_stdin(&id, 0).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let mut cursor = 0;
        loop {
            if tokio::time::Instant::now() >= deadline {
                self.cancel(&id).await?;
                return Err(ledger::error("Job workspace preparation timed out"));
            }
            let page = self.read(&id, cursor).await?;
            cursor = page.next_cursor;
            if let Some(outcome) = page.outcome {
                return if outcome == (ExecOutcome::Exited { code: 0 }) {
                    Ok(())
                } else {
                    Err(ledger::error(
                        "Cannot prepare the job workspace on the remote machine",
                    ))
                };
            }
        }
    }
    async fn drain_stdout_page(
        &self,
        exec_id: &str,
        cursor: &mut u64,
        stdout: &mut Vec<u8>,
    ) -> Result<Option<ExecOutcome>, DaemonError> {
        let page = self.read(exec_id, *cursor).await?;
        *cursor = page.next_cursor;
        for chunk in page.chunks {
            if chunk.stream == ExecStream::Stdout {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&chunk.data_base64)
                    .map_err(|_| ledger::error("Job machine returned unreadable output"))?;
                stdout.extend_from_slice(&bytes);
            }
        }
        Ok(page.outcome)
    }
    pub(super) async fn utility_with_io(
        &self,
        command: Vec<String>,
        stdin: &[u8],
        suffix: &str,
        cancelled: &watch::Receiver<bool>,
    ) -> Result<Vec<u8>, DaemonError> {
        let id = self.open(command, None, suffix).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let mut cursor = 0u64;
        let mut stdout = Vec::new();
        let mut outcome = None;
        let mut offset = 0u64;
        'chunks: for chunk in stdin.chunks(32 * 1024) {
            let mut attempt = 0u32;
            loop {
                if *cancelled.borrow() {
                    let _ = self.cancel(&id).await;
                    return Err(ledger::error("Job cancelled during workspace upload"));
                }
                if tokio::time::Instant::now() >= deadline {
                    let _ = self.cancel(&id).await;
                    return Err(ledger::error("Job workspace preparation timed out"));
                }
                match self.write_attempt(&id, offset, chunk, attempt).await? {
                    ExecInputAttempt::Accepted(next) => {
                        offset = next;
                        break;
                    }
                    ExecInputAttempt::Busy => {
                        // Room exec buffers eight stdin chunks; drain output (waiting up to 250ms)
                        // and retry the same offset with a fresh gateway command id so the target's
                        // ledger does not replay the cached busy error.
                        outcome = self
                            .drain_stdout_page(&id, &mut cursor, &mut stdout)
                            .await?;
                        if outcome.is_some() {
                            break 'chunks;
                        }
                        attempt = attempt.saturating_add(1);
                    }
                }
            }
        }
        if outcome.is_none() {
            let mut attempt = 0u32;
            loop {
                if *cancelled.borrow() {
                    let _ = self.cancel(&id).await;
                    return Err(ledger::error("Job cancelled during workspace upload"));
                }
                if tokio::time::Instant::now() >= deadline {
                    let _ = self.cancel(&id).await;
                    return Err(ledger::error("Job workspace preparation timed out"));
                }
                match self.close_stdin_attempt(&id, offset, attempt).await? {
                    ExecInputAttempt::Accepted(()) => break,
                    ExecInputAttempt::Busy => {
                        outcome = self
                            .drain_stdout_page(&id, &mut cursor, &mut stdout)
                            .await?;
                        if outcome.is_some() {
                            break;
                        }
                        attempt = attempt.saturating_add(1);
                    }
                }
            }
        }
        while outcome.is_none() {
            if *cancelled.borrow() {
                let _ = self.cancel(&id).await;
                return Err(ledger::error("Job cancelled during workspace upload"));
            }
            if tokio::time::Instant::now() >= deadline {
                self.cancel(&id).await?;
                return Err(ledger::error("Job workspace preparation timed out"));
            }
            outcome = self
                .drain_stdout_page(&id, &mut cursor, &mut stdout)
                .await?;
        }
        if outcome == Some(ExecOutcome::Exited { code: 0 }) {
            Ok(stdout)
        } else {
            Err(ledger::error(
                "Cannot prepare the job workspace on the remote machine",
            ))
        }
    }
    /// Deletes the job's uploaded workspace, in a room of its own so it works when the job's rooms
    /// are not at hand any more. The machine's gateway keeps the answer of every state-changing
    /// request under its command id, so each attempt names its own: a retry after a failure would
    /// otherwise be answered with the old failure and never run. Within one attempt the ids stay
    /// the same, so the gateway's own retry of a lost reply is still answered, not run twice.
    pub(super) async fn remove_workspace(&self, root: &str) -> Result<(), DaemonError> {
        let malformed = || ledger::error("Job workspace path is malformed");
        let (job_dir, _) = root.rsplit_once('/').ok_or_else(malformed)?;
        let (jobs_dir, _) = job_dir.rsplit_once('/').ok_or_else(malformed)?;
        let attempt = format!("{}:cleanup:{:032x}", self.job_id, rand::random::<u128>());
        let room = create_target_room(&*self.grant, &attempt, Some(jobs_dir)).await?;
        Self::new(self.grant.clone(), room, attempt)
            .utility(
                vec!["/bin/rm".into(), "-rf".into(), "--".into(), job_dir.into()],
                "cleanup",
            )
            .await
    }
    /// Where the job's workspace goes on the machine, known before any byte is uploaded so it can
    /// be saved first.
    pub(super) async fn locate(
        grant: Arc<dyn GrantedSend>,
        job_id: &str,
    ) -> Result<Located, DaemonError> {
        let home = Self::home(grant, job_id).await?;
        let root = format!(
            "{}/chariox-jobs/{job_id}/workspace",
            home.trim_end_matches('/')
        );
        Ok(Located { home, root })
    }
    async fn home(grant: Arc<dyn GrantedSend>, job_id: &str) -> Result<String, DaemonError> {
        let probe = Self::new(grant, String::new(), job_id.into());
        match probe
            .call(
                "home",
                LocalDaemonRequest::StatKernelFile(StatKernelFileRequest {
                    path: "~/".into(),
                    with_sha256: false,
                }),
            )
            .await?
        {
            LocalDaemonResponse::KernelFileStat { stat } if stat.exists => Ok(stat.path),
            _ => Err(ledger::error("Job machine has no home directory")),
        }
    }

    pub(super) async fn without_workspace(
        grant: Arc<dyn GrantedSend>,
        record: &Record,
    ) -> Result<Self, DaemonError> {
        let command_id = format!("{}:command", record.job_id);
        if record.request.target_directory().is_none() {
            let home = Self::home(grant.clone(), &record.job_id).await?;
            let room = create_target_room(&*grant, &command_id, Some(&home)).await?;
            return Ok(Self::new(grant, room, record.job_id.clone()));
        }
        let directory = record.cwd.to_string_lossy();
        let mut remote = Self::new(grant, String::new(), record.job_id.clone());
        let answer = remote
            .call(
                "directory",
                LocalDaemonRequest::StatKernelFile(StatKernelFileRequest {
                    path: directory.to_string(),
                    with_sha256: false,
                }),
            )
            .await?;
        let LocalDaemonResponse::KernelFileStat { stat } = answer else {
            return Err(ledger::error(
                "The enrolled machine did not confirm the job directory.",
            ));
        };
        if !stat.exists || stat.kind != Some(KernelFileKind::Directory) {
            return Err(ledger::error(format!(
                "The directory {directory} is missing on the enrolled machine. Copy it there with chariox.files.copy and try again."
            )));
        }
        remote.room = create_target_room(&*remote.grant, &command_id, Some(&stat.path)).await?;
        Ok(remote)
    }

    pub(super) async fn prepare(
        grant: Arc<dyn GrantedSend>,
        record: &Record,
        located: &Located,
        manifest: &crate::jobs::Manifest,
        cancelled: &watch::Receiver<bool>,
    ) -> Result<Self, DaemonError> {
        let started = std::time::Instant::now();
        let Located { home, root } = located;
        let workspace = record.transfer_workspace()?;
        let room =
            create_target_room(&*grant, &format!("{}:prepare", record.job_id), Some(home)).await?;
        let preparation = Self::new(grant.clone(), room, record.job_id.clone());
        let relative_cwd = record
            .cwd
            .strip_prefix(workspace.root)
            .map_err(|_| ledger::error("Job directory escaped workspace"))?;
        let cwd = if relative_cwd.as_os_str().is_empty() {
            root.clone()
        } else {
            format!("{root}/{}", relative_cwd.display())
        };
        let entries: Vec<(&String, &crate::jobs::FileState)> = manifest.iter().collect();
        for (path, _) in &entries {
            crate::jobs::relative(path)?;
        }

        // Reuse unchanged file blobs from `~/chariox-jobs/.cache/blobs/<sha256>` on the target
        // machine so repeat jobs upload only what changed. Cached blobs are copied (never
        // hard-linked) with private writable modes so in-job edits cannot corrupt the cache.
        let cache_dir = format!("{}/chariox-jobs/.cache/blobs", home.trim_end_matches('/'));
        let mut missing_indices: BTreeSet<usize> = BTreeSet::new();
        let mut cache_probe_stdin = String::new();
        for (index, (path, state)) in entries.iter().enumerate() {
            if is_cacheable_entry(path, &state.sha256) {
                let exec_flag = if state.executable { '1' } else { '0' };
                cache_probe_stdin
                    .push_str(&format!("{index} {} {exec_flag} {path}\n", state.sha256));
            } else {
                missing_indices.insert(index);
            }
        }

        let materialize_script = r#"
set -eu
root="$1"
cwd="$2"
cache="$3"
umask 077
mkdir -p -- "$root" "$cwd" "$cache"
chmod 700 -- "$(dirname "$cache")" "$cache" 2>/dev/null || true
while IFS=' ' read -r idx sha exec_flag rel; do
  [ -n "$idx" ] || continue
  blob="$cache/$sha"
  if [ -f "$blob" ] && [ ! -L "$blob" ]; then
    dst="$root/$rel"
    parent="$(dirname -- "$dst")"
    if [ ! -d "$parent" ]; then
      mkdir -p -- "$parent"
    fi
    if cp -f -- "$blob" "$dst"; then
      if [ "$exec_flag" = "1" ]; then
        chmod 0700 -- "$dst"
      else
        chmod 0600 -- "$dst"
      fi
      touch -c -- "$blob" 2>/dev/null || true
      continue
    fi
  fi
  printf '%s\n' "$idx"
done
"#;
        match preparation
            .utility_with_io(
                vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    materialize_script.into(),
                    "chariox-stage".into(),
                    root.clone(),
                    cwd.clone(),
                    cache_dir.clone(),
                ],
                cache_probe_stdin.as_bytes(),
                "cache-materialize",
                cancelled,
            )
            .await
        {
            Ok(stdout) => {
                let text = String::from_utf8_lossy(&stdout);
                for line in text.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(index) = trimmed.parse::<usize>() {
                        if index < entries.len() {
                            missing_indices.insert(index);
                        }
                    }
                }
            }
            Err(error) if *cancelled.borrow() => return Err(error),
            Err(_) => {
                // Fall back to full upload if cache materialization could not run. Clear any
                // files already materialized under `$root` so overwrite=false uploads succeed.
                for index in 0..entries.len() {
                    missing_indices.insert(index);
                }
                preparation
                    .utility(
                        vec![
                            "/bin/sh".into(),
                            "-c".into(),
                            "set -eu; rm -rf -- \"$1\"; mkdir -p -- \"$1\" \"$2\"".into(),
                            "chariox-stage-fallback".into(),
                            root.clone(),
                            cwd.clone(),
                        ],
                        "mkdir:fallback-root",
                    )
                    .await?;
            }
        }

        let mut directories = BTreeSet::new();
        for &index in &missing_indices {
            let (path, _) = entries[index];
            if let Some(parent) = Path::new(path)
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                directories.insert(format!("{root}/{}", parent.display()));
            }
        }
        let directories: Vec<_> = directories.into_iter().collect();
        for (index, paths) in directories.chunks(60).enumerate() {
            if *cancelled.borrow() {
                return Err(ledger::error("Job cancelled during workspace upload"));
            }
            let mut command = vec!["/bin/mkdir".into(), "-p".into(), "--".into()];
            command.extend(paths.iter().cloned());
            preparation
                .utility(command, &format!("mkdir:{index}"))
                .await?;
        }

        let mut uploaded_bytes = 0u64;
        let mut uploaded_files = 0usize;
        let mut cache_store_stdin = String::new();
        let mut uncached_executables = Vec::new();
        for &index in &missing_indices {
            let (path, state) = entries[index];
            let local = workspace.checked_path(path)?;
            let mut file = std::fs::File::open(&local)
                .map_err(|e| ledger::error(format!("Cannot upload job file: {e}")))?;
            let size = file
                .metadata()
                .map_err(|e| ledger::error(e.to_string()))?
                .len();
            let mut offset = 0;
            // Preparation replays these command IDs after a reconnect. Keep their upload
            // attempt stable for this job's frozen file, rather than minting a new one on replay.
            let mut identity = Sha256::new();
            identity.update(record.job_id.as_bytes());
            identity.update([0]);
            identity.update(path.as_bytes());
            identity.update([0]);
            identity.update(state.sha256.as_bytes());
            let upload_id = uuid::Uuid::from_bytes(
                identity.finalize()[..16]
                    .try_into()
                    .expect("a SHA-256 holds sixteen bytes"),
            );
            loop {
                if *cancelled.borrow() {
                    return Err(ledger::error("Job cancelled during workspace upload"));
                }
                let mut chunk = vec![0; KERNEL_FILE_MAX_CHUNK_BYTES as usize];
                let read = file
                    .read(&mut chunk)
                    .map_err(|e| ledger::error(e.to_string()))?;
                chunk.truncate(read);
                match preparation
                    .call(
                        &format!("upload:{index}:{offset}"),
                        LocalDaemonRequest::WriteKernelFile(WriteKernelFileRequest {
                            upload_id,
                            path: format!("{root}/{path}"),
                            offset,
                            data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                            total_size: size,
                            sha256: Some(state.sha256.clone()),
                            overwrite: false,
                        }),
                    )
                    .await?
                {
                    LocalDaemonResponse::KernelFileWritten {
                        received, complete, ..
                    } => {
                        offset = received;
                        if complete {
                            break;
                        }
                    }
                    _ => return Err(ledger::error("Job machine did not accept workspace bytes")),
                }
                if read == 0 {
                    return Err(ledger::error(
                        "Job source changed during upload; retry after saving the workspace",
                    ));
                }
            }
            uploaded_bytes = uploaded_bytes.saturating_add(size);
            uploaded_files += 1;
            if is_cacheable_entry(path, &state.sha256) {
                let exec_flag = if state.executable { '1' } else { '0' };
                cache_store_stdin.push_str(&format!("{} {exec_flag} {path}\n", state.sha256));
            } else if state.executable {
                uncached_executables.push(format!("{root}/{path}"));
            }
        }

        // Apply executable bits on uploaded files and record their verified bytes in the target
        // blob cache (bounded to 4000 newest blobs) so subsequent jobs on this machine reuse them.
        if !cache_store_stdin.is_empty() {
            let store_script = r#"
set -eu
root="$1"
cache="$2"
umask 077
mkdir -p -- "$cache" 2>/dev/null || true
while IFS=' ' read -r sha exec_flag rel; do
  [ -n "$sha" ] || continue
  src="$root/$rel"
  if [ "$exec_flag" = "1" ]; then
    chmod +x -- "$src"
  fi
  blob="$cache/$sha"
  if [ ! -f "$blob" ] || [ -L "$blob" ]; then
    tmp="$cache/.tmp.$$.$sha"
    if cp -f -- "$src" "$tmp" 2>/dev/null && chmod 0400 -- "$tmp" 2>/dev/null && mv -f -- "$tmp" "$blob" 2>/dev/null; then
      :
    else
      rm -f -- "$tmp" 2>/dev/null || true
    fi
  else
    touch -c -- "$blob" 2>/dev/null || true
  fi
done
ls -1t -- "$cache" 2>/dev/null | sed -n '4001,$p' | while IFS= read -r old; do
  [ -n "$old" ] || continue
  rm -f -- "$cache/$old" 2>/dev/null || true
done
"#;
            preparation
                .utility_with_io(
                    vec![
                        "/bin/sh".into(),
                        "-c".into(),
                        store_script.into(),
                        "chariox-cache-store".into(),
                        root.clone(),
                        cache_dir.clone(),
                    ],
                    cache_store_stdin.as_bytes(),
                    "cache-store",
                    cancelled,
                )
                .await?;
        }
        // Fallback chmod for any executable path that was not eligible for the line-based cache script.
        for (index, paths) in uncached_executables.chunks(60).enumerate() {
            let mut command = vec!["/bin/chmod".into(), "+x".into(), "--".into()];
            command.extend(paths.iter().cloned());
            preparation
                .utility(command, &format!("chmod:{index}"))
                .await?;
        }
        let cached_files = entries.len().saturating_sub(uploaded_files);
        crate::logging::info_with_fields(
            "daemon.jobs",
            "remote job workspace prepared",
            serde_json::json!({
                "job_id": record.job_id,
                "total_files": entries.len(),
                "uploaded_files": uploaded_files,
                "uploaded_bytes": uploaded_bytes,
                "cached_files": cached_files,
                "elapsed_ms": started.elapsed().as_millis() as u64,
            }),
        );
        let room =
            create_target_room(&*grant, &format!("{}:command", record.job_id), Some(&cwd)).await?;
        Ok(Self::new(grant, room, record.job_id.clone()))
    }

    pub(super) async fn return_files(
        &self,
        root: &str,
        record: &Record,
        base: &crate::jobs::Manifest,
        uploaded: &crate::jobs::Manifest,
    ) -> Result<(Vec<String>, Vec<String>), DaemonError> {
        let workspace = record.transfer_workspace()?;
        let mut pending = vec![String::new()];
        let mut remote = BTreeMap::new();
        let mut total = 0u64;
        while let Some(directory) = pending.pop() {
            let path = if directory.is_empty() {
                root.to_owned()
            } else {
                format!("{root}/{directory}")
            };
            let mut offset = 0;
            loop {
                let (entries, more) = match self
                    .call(
                        &format!("return-list:{directory}:{offset}"),
                        LocalDaemonRequest::ListKernelDirectory(ListKernelDirectoryRequest {
                            path: path.clone(),
                            offset,
                        }),
                    )
                    .await?
                {
                    LocalDaemonResponse::KernelDirectoryListed {
                        entries, truncated, ..
                    } => (entries, truncated),
                    _ => {
                        return Err(ledger::error(
                            "Job machine did not return a workspace listing",
                        ))
                    }
                };
                offset += entries.len() as u64;
                for entry in entries {
                    let relative = if directory.is_empty() {
                        entry.name
                    } else {
                        format!("{directory}/{}", entry.name)
                    };
                    crate::jobs::relative(&relative)?;
                    if crate::jobs::hard_excluded(&relative) {
                        continue;
                    }
                    let ignored = workspace.ignored(&relative);
                    let output = record.request.outputs.iter().any(|pattern| crate::workspace_live_sync_ignore::workspace_live_sync_ignore_pattern_matches(pattern, &relative));
                    if entry.kind == KernelFileKind::Directory {
                        if !ignored
                            || record
                                .request
                                .outputs
                                .iter()
                                .any(|pattern| crate::workspace_live_sync_ignore::workspace_live_sync_pattern_may_match_below(pattern, &relative))
                        {
                            pending.push(relative);
                        }
                    } else if entry.kind == KernelFileKind::File && (!ignored || output) {
                        total = total.saturating_add(entry.size);
                        crate::jobs::check_transfer_limit(
                            "return",
                            workspace.root,
                            total,
                            remote.len() + 1,
                        )?;
                        let stat = match self
                            .call(
                                &format!("return-stat:{relative}"),
                                LocalDaemonRequest::StatKernelFile(StatKernelFileRequest {
                                    path: format!("{root}/{relative}"),
                                    with_sha256: true,
                                }),
                            )
                            .await?
                        {
                            LocalDaemonResponse::KernelFileStat { stat } => stat,
                            _ => {
                                return Err(ledger::error("Job machine did not return a file hash"))
                            }
                        };
                        if let Some(sha256) = stat.sha256 {
                            let mode = stat.mode.unwrap_or(entry.mode);
                            remote.insert(
                                relative,
                                crate::jobs::FileState {
                                    sha256,
                                    executable: mode & 0o111 != 0,
                                },
                            );
                        }
                    }
                }
                if !more {
                    break;
                }
            }
        }
        let changed: BTreeSet<_> = uploaded
            .keys()
            .chain(remote.keys())
            .filter(|path| base.get(*path) != remote.get(*path))
            .cloned()
            .collect();
        let (mut files, mut conflicts) = (vec![], vec![]);
        for path in changed {
            let returned = if let Some(expected) = remote.get(&path) {
                let mut bytes = vec![];
                loop {
                    let offset = bytes.len() as u64;
                    match self
                        .call(
                            &format!("return-read:{path}:{offset}"),
                            LocalDaemonRequest::ReadKernelFile(ReadKernelFileRequest {
                                path: format!("{root}/{path}"),
                                offset,
                                length: KERNEL_FILE_MAX_CHUNK_BYTES,
                            }),
                        )
                        .await?
                    {
                        LocalDaemonResponse::KernelFileChunk {
                            data_base64, eof, ..
                        } => {
                            bytes.extend(
                                base64::engine::general_purpose::STANDARD
                                    .decode(data_base64)
                                    .map_err(|_| ledger::error("Invalid job file encoding"))?,
                            );
                            if bytes.len() > 2 * 1024 * 1024 * 1024 {
                                return Err(ledger::error("Job returned an oversized file"));
                            }
                            if eof {
                                break;
                            }
                        }
                        _ => return Err(ledger::error("Job machine did not return file bytes")),
                    }
                }
                use sha2::Digest;
                if format!("{:x}", sha2::Sha256::digest(&bytes)) != expected.sha256 {
                    return Err(ledger::error(
                        "Job return changed while being read; its hash does not match",
                    ));
                }
                Some(crate::jobs::ReturnedFile {
                    bytes,
                    executable: expected.executable,
                })
            } else {
                None
            };
            let applied = crate::jobs::apply_return(
                workspace.root,
                &record.job_id,
                &path,
                base.get(&path),
                returned.as_ref(),
            )?;
            if applied {
                files.push(path);
            } else {
                conflicts.push(path);
            }
        }
        Ok((files, conflicts))
    }
}

fn is_cacheable_entry(path: &str, sha256: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(' ')
        && !path.ends_with(' ')
        && !path.bytes().any(|b| matches!(b, b'\n' | b'\r' | 0))
        && sha256.len() == 64
        && sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
