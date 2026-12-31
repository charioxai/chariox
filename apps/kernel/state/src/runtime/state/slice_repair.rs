// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3136 (local protocol 1147): repair host-wide Slices setup on this machine
//! using only the cryptographically verified `bin/chariox-setup` of the running
//! release, coalescing concurrent owner and agent repair requests.
use super::*;
use crate::config::VaultUseTarget;
use crate::provider_updates::{open_verified_installed_setup, VerifiedSetupExecutable};
use crate::runtime::kernel_access::error;
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

pub const SLICES_REPAIR: &str = "chariox.slices.repair";
const DEFAULT_REPAIR_TIMEOUT_SECONDS: u64 = 120;
const MAX_REPAIR_TIMEOUT_SECONDS: u64 = 240;
const ROOT_CHECKSUM_MISMATCH_EXIT: i32 = 67;

/// Root-side wrapper for elevated Linux launches (`sudo` / `pkexec`).
/// Copies the setup binary into a root-owned `0700` temp file and re-checks the
/// signed SHA-256 right before executing `--slices` so a post-open file swap can
/// never execute as root.
const LINUX_ROOT_VERIFY_AND_RUN: &str = r#"umask 077
[ -f "$2" ] && [ ! -L "$2" ] || exit 67
tmp=$(mktemp) || exit 66
trap 'rm -f "$tmp"' EXIT
cp -- "$2" "$tmp" || exit 66
actual=$(sha256sum "$tmp" | awk '{print $1}') || exit 66
[ "$actual" = "$1" ] || exit 67
chmod 0700 "$tmp" || exit 66
"$tmp" --slices
"#;

/// Root-side wrapper for elevated macOS launches (`sudo` / `osascript`).
/// Written and unit-tested; not tried on a Mac.
const MACOS_ROOT_VERIFY_AND_RUN: &str = r#"umask 077
[ -f "$2" ] && [ ! -L "$2" ] || exit 67
tmp=$(mktemp) || exit 66
trap 'rm -f "$tmp"' EXIT
cp -- "$2" "$tmp" || exit 66
actual=$(shasum -a 256 "$tmp" | awk '{print $1}') || exit 66
[ "$actual" = "$1" ] || exit 67
chmod 0700 "$tmp" || exit 66
"$tmp" --slices
"#;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SliceRepairOutcome {
    pub machine: String,
    pub status: String,
    pub detail: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentRepairArgs {
    #[serde(default)]
    machine: Option<String>,
    #[serde(default)]
    credential_id: Option<String>,
    #[serde(default)]
    timeout_seconds: Option<u64>,
}

pub fn slice_repair_spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: SLICES_REPAIR.into(),
        description: "Set up host-wide Docker admission locks for Slices on this machine using the installed release's verified Chariox Setup binary. Uses the saved Machine login Vault entry for this machine when present, or the system's own elevation.".into(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "machine": { "type": "string", "description": "this (default)" },
                "credential_id": { "type": "string", "description": "Optional Machine login Vault entry id or name for this machine" },
                "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": MAX_REPAIR_TIMEOUT_SECONDS }
            },
            "additionalProperties": false
        }),
    }
}

type SliceRepairResult = Result<SliceRepairOutcome, String>;
type SliceRepairSlot = Arc<Mutex<Option<watch::Receiver<Option<SliceRepairResult>>>>>;

/// Coalesces concurrent slice-repair calls on one kernel: while one repair runs,
/// every subsequent owner or agent caller awaits and receives its exact result.
#[derive(Clone, Default)]
pub struct SliceRepairFlight {
    inflight: SliceRepairSlot,
}

struct InflightGuard {
    inflight: SliceRepairSlot,
    tx: Option<watch::Sender<Option<SliceRepairResult>>>,
}

impl InflightGuard {
    fn finish(mut self, result: Result<SliceRepairOutcome, String>) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result));
        }
        *self
            .inflight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(Err("Slices repair was interrupted.".into())));
        }
        *self
            .inflight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

impl SliceRepairFlight {
    pub async fn run_or_join<F, Fut>(&self, work: F) -> Result<SliceRepairOutcome, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<SliceRepairOutcome, String>>,
    {
        let existing = {
            let mut slot = self
                .inflight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(rx) = slot.as_ref() {
                Ok(rx.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                *slot = Some(rx);
                Err(InflightGuard {
                    inflight: self.inflight.clone(),
                    tx: Some(tx),
                })
            }
        };

        match existing {
            Ok(mut rx) => loop {
                if let Some(result) = rx.borrow().clone() {
                    return result;
                }
                if rx.changed().await.is_err() {
                    return Err("Slices repair ended without a result.".into());
                }
            },
            Err(guard) => {
                let result = work().await;
                guard.finish(result.clone());
                result
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SliceRepairElevation {
    /// Vault has a Machine login entry (or caller named one), but the Vault is locked.
    VaultLocked,
    /// Open Vault with a resolved Machine login entry id: reuse `owner_privileged_run` / `privileged_run`.
    VaultPassword { credential_id: String },
    /// Kernel already runs as root (uid 0): execute the verified open file directly.
    DirectRoot,
    /// Non-interactive `sudo -n` succeeds on this host.
    PasswordlessSudo { sudo: PathBuf },
    /// Linux local graphical session with `/usr/bin/pkexec`.
    LinuxPkexec { pkexec: PathBuf },
    /// macOS local graphical session with `/usr/bin/osascript` (written & unit-tested; not tried on a Mac).
    MacosOsascript { osascript: PathBuf },
    /// Multiple Machine login entries exist for this machine and none was named.
    AmbiguousVaultEntries { entries: Vec<String> },
    /// Headless host with neither passwordless sudo nor a saved Machine login entry.
    NeedsMachineLogin,
}

#[derive(Debug, Clone)]
pub struct ElevationProbe {
    pub is_root: bool,
    pub vault_unlocked: bool,
    pub matching_machine_logins: Vec<String>,
    pub explicit_credential_id: Option<String>,
    pub sudo_path: Option<PathBuf>,
    pub passwordless_sudo: bool,
    pub linux_gui_pkexec: Option<PathBuf>,
    pub macos_osascript: Option<PathBuf>,
}

/// Pure decision function for elevation order.
/// Condition 2: if a matching Machine login Vault entry exists (or caller named one)
/// and the Vault is locked, returns `VaultLocked` and never falls through.
pub fn choose_elevation_method(probe: &ElevationProbe) -> SliceRepairElevation {
    if probe.explicit_credential_id.is_some() || !probe.matching_machine_logins.is_empty() {
        if !probe.vault_unlocked {
            return SliceRepairElevation::VaultLocked;
        }
        if let Some(id) = probe.explicit_credential_id.clone() {
            return SliceRepairElevation::VaultPassword { credential_id: id };
        }
        if probe.matching_machine_logins.len() == 1 {
            return SliceRepairElevation::VaultPassword {
                credential_id: probe.matching_machine_logins[0].clone(),
            };
        }
        return SliceRepairElevation::AmbiguousVaultEntries {
            entries: probe.matching_machine_logins.clone(),
        };
    }

    if probe.is_root {
        return SliceRepairElevation::DirectRoot;
    }
    if probe.passwordless_sudo {
        if let Some(sudo) = probe.sudo_path.clone() {
            return SliceRepairElevation::PasswordlessSudo { sudo };
        }
    }
    if let Some(pkexec) = probe.linux_gui_pkexec.clone() {
        return SliceRepairElevation::LinuxPkexec { pkexec };
    }
    if let Some(osascript) = probe.macos_osascript.clone() {
        return SliceRepairElevation::MacosOsascript { osascript };
    }
    SliceRepairElevation::NeedsMachineLogin
}

pub fn cross_machine_repair_refusal(own: &str, other: &str) -> String {
    let target = other.trim();
    if target.is_empty() {
        format!(
            "This agent cannot repair Slices on another machine from {own}; start or message an agent on that machine to repair Slices there."
        )
    } else {
        format!(
            "This agent cannot repair Slices on {target} from {own}; start or message an agent on {target} to repair Slices there."
        )
    }
}

pub fn root_verify_wrapper_argv(
    verified_sha256: &str,
    setup_path: &Path,
    macos: bool,
) -> Result<Vec<String>, String> {
    let path_str = setup_path
        .to_str()
        .ok_or_else(|| "The installed Chariox Setup path is not valid UTF-8.".to_string())?;
    let script = if macos {
        MACOS_ROOT_VERIFY_AND_RUN
    } else {
        LINUX_ROOT_VERIFY_AND_RUN
    };
    Ok(vec![
        "/bin/sh".into(),
        "-c".into(),
        script.into(),
        "chariox-slices-repair".into(),
        verified_sha256.into(),
        path_str.into(),
    ])
}

/// Builds the AppleScript source for macOS native elevation (`with administrator privileges`).
/// Only `sha256` (strictly 64 hex chars) and single-quote-escaped `setup_path` enter the script.
/// Written and unit-tested; not tried on a Mac.
pub fn macos_osascript_source(verified_sha256: &str, setup_path: &Path) -> Result<String, String> {
    if verified_sha256.len() != 64
        || !verified_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err("Invalid verified Setup checksum.".into());
    }
    let path_str = setup_path
        .to_str()
        .ok_or_else(|| "The installed Chariox Setup path is not valid UTF-8.".to_string())?;
    let quoted_path = shell_single_quote(path_str);
    let shell_cmd = format!(
        "/bin/sh -c {} chariox-slices-repair {} {}",
        shell_single_quote(MACOS_ROOT_VERIFY_AND_RUN),
        shell_single_quote(verified_sha256),
        quoted_path,
    );
    let escaped_applescript = shell_cmd.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!(
        "do shell script \"{escaped_applescript}\" with administrator privileges"
    ))
}

fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn repair_timeout(seconds: Option<u64>) -> Result<Duration, DaemonError> {
    match seconds.unwrap_or(DEFAULT_REPAIR_TIMEOUT_SECONDS) {
        s @ 1..=MAX_REPAIR_TIMEOUT_SECONDS => Ok(Duration::from_secs(s)),
        _ => Err(error(format!(
            "timeout_seconds must be 1-{MAX_REPAIR_TIMEOUT_SECONDS}"
        ))),
    }
}

fn matching_local_machine_login_ids(own_kernel_id: &str) -> Vec<String> {
    let target = VaultUseTarget::MachineLogin {
        kernel_id: own_kernel_id.to_owned(),
    };
    let Ok(registry) = crate::credential::CharioxCredentialRegistry::user() else {
        return Vec::new();
    };
    let Ok(list) = registry.list() else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in list {
        let Some(binding) = entry.metadata.as_ref().and_then(|m| m.use_binding.as_ref()) else {
            continue;
        };
        if binding.target == target || binding.extra_targets.contains(&target) {
            ids.push(entry.id);
        }
    }
    ids.sort();
    ids
}

fn find_system_program(names: &[&str]) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|raw| std::env::split_paths(&raw).collect())
        .unwrap_or_default();
    for standard in [
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ] {
        let candidate = PathBuf::from(standard);
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    for dir in dirs {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn probe_passwordless_sudo(sudo: &Path) -> bool {
    let mut cmd = crate::process_spawn::command(sudo);
    cmd.args(["-n", "true"]);
    crate::runtime::bounded_process::capture::capture(cmd, Duration::from_secs(5))
        .is_ok_and(|out| out.status.success())
}

fn probe_local_gui_pkexec() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_display {
        return None;
    }
    let pkexec = PathBuf::from("/usr/bin/pkexec");
    pkexec.is_file().then_some(pkexec)
}

fn probe_macos_osascript() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let osascript = PathBuf::from("/usr/bin/osascript");
    osascript.is_file().then_some(osascript)
}

fn is_current_uid_root() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Runs the already-opened, verified `VerifiedSetupExecutable` directly as root.
/// On Linux, executes `/proc/self/fd/<dup_fd> --slices` from the exact open descriptor
/// so even deleting or replacing the path on disk cannot swap the binary.
#[cfg(target_os = "linux")]
fn run_verified_open_file_direct(
    verified: &VerifiedSetupExecutable,
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    use std::os::unix::io::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;

    let raw_fd = verified.file.as_raw_fd();
    let dup_fd = unsafe { libc::dup(raw_fd) };
    if dup_fd < 0 {
        return Err("Could not prepare the verified Chariox Setup file for execution.".into());
    }
    // Keep dup_fd closed in this process once the helper finishes.
    struct OwnedFd(libc::c_int);
    impl Drop for OwnedFd {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }
    let owned = OwnedFd(dup_fd);
    let fd_path = format!("/proc/self/fd/{}", owned.0);
    let mut cmd = crate::process_spawn::command(&fd_path);
    cmd.arg("--slices");
    let inherited_fd = owned.0;
    // SAFETY: `fcntl(F_SETFD, 0)` is async-signal-safe and clears FD_CLOEXEC
    // solely on the duplicated read-only descriptor for this child's execve.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(inherited_fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = crate::runtime::bounded_process::capture::capture(cmd, timeout)
        .map_err(|_| "Slices repair timed out.".to_string())?;
    let code = output.status.code().unwrap_or(1);
    Ok((
        code,
        String::from_utf8_lossy(&output.stdout).trim().to_string(),
        String::from_utf8_lossy(&output.stderr).trim().to_string(),
    ))
}

#[cfg(not(target_os = "linux"))]
fn run_verified_open_file_direct(
    verified: &VerifiedSetupExecutable,
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let argv =
        root_verify_wrapper_argv(&verified.sha256, &verified.path, cfg!(target_os = "macos"))?;
    let mut cmd = crate::process_spawn::command(&argv[0]);
    cmd.args(&argv[1..]);
    let output = crate::runtime::bounded_process::capture::capture(cmd, timeout)
        .map_err(|_| "Slices repair timed out.".to_string())?;
    let code = output.status.code().unwrap_or(1);
    Ok((
        code,
        String::from_utf8_lossy(&output.stdout).trim().to_string(),
        String::from_utf8_lossy(&output.stderr).trim().to_string(),
    ))
}

fn format_repair_failure(exit_code: Option<i32>, stdout: &str, stderr: &str) -> String {
    if exit_code == Some(ROOT_CHECKSUM_MISMATCH_EXIT) {
        return "The installed Chariox Setup file was modified before repair could start.".into();
    }
    let detail = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .find(|line| !line.is_empty());
    match detail {
        Some(line) if !line.to_ascii_lowercase().contains("administrator") => line.to_string(),
        _ => "Slices could not be set up on this machine yet.".into(),
    }
}

fn format_pkexec_failure(code: i32, stdout: &str, stderr: &str) -> String {
    if code == 126 {
        return "Slices repair was cancelled.".into();
    }
    if code == 127 {
        let lower = stderr.to_ascii_lowercase();
        if lower.contains("dismissed") || lower.contains("cancel") {
            return "Slices repair was cancelled.".into();
        }
        return "Slices repair could not be started.".into();
    }
    format_repair_failure(Some(code), stdout, stderr)
}

impl KernelRuntimeState {
    fn repair_error(message: impl Into<String>) -> DaemonError {
        DaemonError::LocalTransport {
            operation: "slice.repair",
            message: message.into(),
        }
    }

    fn slice_access_denied() -> DaemonError {
        DaemonError::LocalTransport {
            operation: "slice.authorize",
            message: "Only the owner of this machine or their own agents can access slices."
                .to_string(),
        }
    }

    fn authorize_agent_slice_repair(
        &self,
        context: &super::vault_use::VaultAgentContext,
    ) -> Result<(), DaemonError> {
        if context.home.is_some()
            || !self.acts_for_kernel_owner(&context.owner_user_id)
            || !self.is_live_owner_agent_for_slices(&context.agent_id)
        {
            return Err(Self::slice_access_denied());
        }
        Ok(())
    }

    /// Owner request (`LocalDaemonRequest::RepairMachineSlices`, local protocol 1147).
    pub async fn owner_repair_machine_slices(
        &self,
        credential_id: Option<String>,
        timeout_seconds: Option<u64>,
    ) -> Result<SliceRepairOutcome, DaemonError> {
        let timeout = repair_timeout(timeout_seconds)?;
        let own = self.owned.config_projection.snapshot().daemon_id;
        let state = self.clone();
        self.slice_repair_flight
            .run_or_join(move || async move {
                state
                    .execute_owner_slice_repair(own, credential_id, timeout)
                    .await
            })
            .await
            .map_err(Self::repair_error)
    }

    /// Agent runtime tool (`chariox.slices.repair`).
    pub async fn agent_repair_machine_slices(
        &self,
        token: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(token);
        let [run] = runs.as_slice() else {
            return Err(Self::slice_access_denied());
        };
        let home = self.remote_credential_context_for_provider_run(run).await;
        let Some(agent_id) = run.agent_instance_id() else {
            return Err(Self::slice_access_denied());
        };
        if home.is_some() || !self.is_live_owner_agent_for_slices(agent_id) {
            return Err(Self::slice_access_denied());
        }
        let context = self.vault_leased_context(token).await?;
        self.authorize_agent_slice_repair(&context)?;
        self.recheck_privileged_command_context(&context)?;
        let args: AgentRepairArgs = serde_json::from_value(arguments)
            .map_err(|e| error(format!("invalid slices repair arguments: {e}")))?;
        let own = self.owned.config_projection.snapshot().daemon_id;
        if let Some(other) = args.machine.as_deref() {
            let trimmed = other.trim();
            if !trimmed.is_empty() && trimmed != "this" && trimmed != own {
                return Err(error(cross_machine_repair_refusal(&own, other)));
            }
        }
        let timeout = repair_timeout(args.timeout_seconds)?;
        let state = self.clone();
        let token = token.to_owned();
        let outcome = self
            .slice_repair_flight
            .run_or_join(move || async move {
                state
                    .execute_agent_slice_repair(own, token, context, args.credential_id, timeout)
                    .await
            })
            .await
            .map_err(Self::repair_error)?;
        Ok(RuntimeToolResult {
            ok: true,
            payload: serde_json::to_value(&outcome)
                .map_err(|e| error(format!("slices repair result: {e}")))?,
        })
    }

    async fn execute_owner_slice_repair(
        &self,
        own: String,
        explicit_credential_id: Option<String>,
        timeout: Duration,
    ) -> Result<SliceRepairOutcome, String> {
        let kernel_exe = std::env::current_exe()
            .map_err(|_| "Could not resolve the running Chariox kernel.".to_string())?;
        let verified =
            tokio::task::spawn_blocking(move || open_verified_installed_setup(&kernel_exe))
                .await
                .map_err(|_| "Slices repair verification failed.".to_string())??;

        let vault_unlocked = self.require_unlocked_vault().is_ok();
        let matching_machine_logins = tokio::task::spawn_blocking({
            let own = own.clone();
            move || matching_local_machine_login_ids(&own)
        })
        .await
        .unwrap_or_default();

        let sudo_path = find_system_program(&["sudo"]);
        let passwordless_sudo = if !is_current_uid_root()
            && explicit_credential_id.is_none()
            && matching_machine_logins.is_empty()
        {
            match sudo_path.clone() {
                Some(sudo) => tokio::task::spawn_blocking(move || probe_passwordless_sudo(&sudo))
                    .await
                    .unwrap_or(false),
                None => false,
            }
        } else {
            false
        };

        let probe = ElevationProbe {
            is_root: is_current_uid_root(),
            vault_unlocked,
            matching_machine_logins,
            explicit_credential_id,
            sudo_path,
            passwordless_sudo,
            linux_gui_pkexec: probe_local_gui_pkexec(),
            macos_osascript: probe_macos_osascript(),
        };

        match choose_elevation_method(&probe) {
            SliceRepairElevation::VaultLocked => Err(
                "The Vault is locked. Unlock the Vault to use its saved machine sign-in, then try again."
                    .into(),
            ),
            SliceRepairElevation::AmbiguousVaultEntries { entries } => Err(format!(
                "More than one saved Machine login exists for {own} ({}). Remove duplicates or choose one, then try again.",
                entries.join(", ")
            )),
            SliceRepairElevation::NeedsMachineLogin => Err(format!(
                "No saved machine sign-in was found for {own}. Save a Machine login entry for {own} in the Vault, then try again."
            )),
            SliceRepairElevation::VaultPassword { credential_id } => {
                let argv = root_verify_wrapper_argv(
                    &verified.sha256,
                    &verified.path,
                    cfg!(target_os = "macos"),
                )?;
                let outcome = self
                    .owner_privileged_run(
                        &credential_id,
                        argv,
                        None,
                        Some(timeout.as_secs().max(1)),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                // Keep verified open until root execution finishes.
                let _keep = verified;
                if outcome.status == "exited" && outcome.exit_code == Some(0) {
                    Ok(SliceRepairOutcome {
                        machine: own,
                        status: "repaired".into(),
                        detail: "Slices are ready on this machine.".into(),
                    })
                } else {
                    Err(format_repair_failure(
                        outcome.exit_code,
                        &outcome.stdout,
                        &outcome.stderr,
                    ))
                }
            }
            SliceRepairElevation::DirectRoot => {
                let (code, stdout, stderr) =
                    tokio::task::spawn_blocking(move || run_verified_open_file_direct(&verified, timeout))
                        .await
                        .map_err(|_| "Slices repair task failed.".to_string())??;
                if code == 0 {
                    Ok(SliceRepairOutcome {
                        machine: own,
                        status: "repaired".into(),
                        detail: "Slices are ready on this machine.".into(),
                    })
                } else {
                    Err(format_repair_failure(Some(code), &stdout, &stderr))
                }
            }
            SliceRepairElevation::PasswordlessSudo { sudo } => {
                let argv = root_verify_wrapper_argv(
                    &verified.sha256,
                    &verified.path,
                    cfg!(target_os = "macos"),
                )?;
                let (code, stdout, stderr) = tokio::task::spawn_blocking(move || {
                    let _keep = verified;
                    let mut cmd = crate::process_spawn::command(&sudo);
                    cmd.args(["-n", "--"]).args(&argv);
                    let output = crate::runtime::bounded_process::capture::capture(cmd, timeout)
                        .map_err(|_| "Slices repair timed out.".to_string())?;
                    Ok::<_, String>((
                        output.status.code().unwrap_or(1),
                        String::from_utf8_lossy(&output.stdout).trim().to_string(),
                        String::from_utf8_lossy(&output.stderr).trim().to_string(),
                    ))
                })
                .await
                .map_err(|_| "Slices repair task failed.".to_string())??;
                if code == 0 {
                    Ok(SliceRepairOutcome {
                        machine: own,
                        status: "repaired".into(),
                        detail: "Slices are ready on this machine.".into(),
                    })
                } else {
                    Err(format_repair_failure(Some(code), &stdout, &stderr))
                }
            }
            SliceRepairElevation::LinuxPkexec { pkexec } => {
                let argv = root_verify_wrapper_argv(&verified.sha256, &verified.path, false)?;
                let (code, stdout, stderr) = tokio::task::spawn_blocking(move || {
                    let _keep = verified;
                    let mut cmd = crate::process_spawn::command(&pkexec);
                    cmd.args(&argv);
                    let output = crate::runtime::bounded_process::capture::capture(cmd, timeout)
                        .map_err(|_| "Slices repair timed out.".to_string())?;
                    Ok::<_, String>((
                        output.status.code().unwrap_or(1),
                        String::from_utf8_lossy(&output.stdout).trim().to_string(),
                        String::from_utf8_lossy(&output.stderr).trim().to_string(),
                    ))
                })
                .await
                .map_err(|_| "Slices repair task failed.".to_string())??;
                if code == 0 {
                    Ok(SliceRepairOutcome {
                        machine: own,
                        status: "repaired".into(),
                        detail: "Slices are ready on this machine.".into(),
                    })
                } else {
                    Err(format_pkexec_failure(code, &stdout, &stderr))
                }
            }
            SliceRepairElevation::MacosOsascript { osascript } => {
                let script = macos_osascript_source(&verified.sha256, &verified.path)?;
                let (code, stdout, stderr) = tokio::task::spawn_blocking(move || {
                    let _keep = verified;
                    let mut cmd = crate::process_spawn::command(&osascript);
                    cmd.args(["-e", &script]);
                    let output = crate::runtime::bounded_process::capture::capture(cmd, timeout)
                        .map_err(|_| "Slices repair timed out.".to_string())?;
                    Ok::<_, String>((
                        output.status.code().unwrap_or(1),
                        String::from_utf8_lossy(&output.stdout).trim().to_string(),
                        String::from_utf8_lossy(&output.stderr).trim().to_string(),
                    ))
                })
                .await
                .map_err(|_| "Slices repair task failed.".to_string())??;
                if code == 0 {
                    Ok(SliceRepairOutcome {
                        machine: own,
                        status: "repaired".into(),
                        detail: "Slices are ready on this machine.".into(),
                    })
                } else if stderr.contains("-128") {
                    Err("Slices repair was cancelled.".into())
                } else {
                    Err(format_repair_failure(Some(code), &stdout, &stderr))
                }
            }
        }
    }

    async fn execute_agent_slice_repair(
        &self,
        own: String,
        token: String,
        context: super::vault_use::VaultAgentContext,
        explicit_credential_id: Option<String>,
        timeout: Duration,
    ) -> Result<SliceRepairOutcome, String> {
        self.authorize_agent_slice_repair(&context)
            .map_err(|e| e.to_string())?;
        let kernel_exe = std::env::current_exe()
            .map_err(|_| "Could not resolve the running Chariox kernel.".to_string())?;
        let verified =
            tokio::task::spawn_blocking(move || open_verified_installed_setup(&kernel_exe))
                .await
                .map_err(|_| "Slices repair verification failed.".to_string())??;

        let resolved_vault_id = if explicit_credential_id.is_some() {
            explicit_credential_id
        } else {
            let matching = tokio::task::spawn_blocking({
                let own = own.clone();
                move || matching_local_machine_login_ids(&own)
            })
            .await
            .unwrap_or_default();
            if matching.len() == 1 {
                Some(matching[0].clone())
            } else if matching.len() > 1 {
                return Err(format!(
                    "More than one saved Machine login exists for {own} ({}). Pass credential_id to choose one.",
                    matching.join(", ")
                ));
            } else {
                None
            }
        };

        if let Some(credential_id) = resolved_vault_id {
            // Reuses `chariox.privileged.run`, which enforces Vault unlock (never falling through).
            let argv = root_verify_wrapper_argv(
                &verified.sha256,
                &verified.path,
                cfg!(target_os = "macos"),
            )?;
            let result = self
                .privileged_run(
                    &token,
                    serde_json::json!({
                        "credential_id": credential_id,
                        "argv": argv,
                        "timeout_seconds": timeout.as_secs().max(1),
                    }),
                )
                .await
                .map_err(|e| e.to_string())?;
            let _keep = verified;
            let outcome: crate::local::PrivilegedRunOutcome =
                serde_json::from_value(result.payload)
                    .map_err(|e| format!("slices repair outcome: {e}"))?;
            if outcome.status == "exited" && outcome.exit_code == Some(0) {
                return Ok(SliceRepairOutcome {
                    machine: own,
                    status: "repaired".into(),
                    detail: "Slices are ready on this machine.".into(),
                });
            }
            return Err(format_repair_failure(
                outcome.exit_code,
                &outcome.stdout,
                &outcome.stderr,
            ));
        }

        if is_current_uid_root() {
            let (code, stdout, stderr) = tokio::task::spawn_blocking(move || {
                run_verified_open_file_direct(&verified, timeout)
            })
            .await
            .map_err(|_| "Slices repair task failed.".to_string())??;
            return if code == 0 {
                Ok(SliceRepairOutcome {
                    machine: own,
                    status: "repaired".into(),
                    detail: "Slices are ready on this machine.".into(),
                })
            } else {
                Err(format_repair_failure(Some(code), &stdout, &stderr))
            };
        }

        if let Some(sudo) = find_system_program(&["sudo"]) {
            let passwordless = tokio::task::spawn_blocking({
                let sudo = sudo.clone();
                move || probe_passwordless_sudo(&sudo)
            })
            .await
            .unwrap_or(false);
            if passwordless {
                let argv = root_verify_wrapper_argv(
                    &verified.sha256,
                    &verified.path,
                    cfg!(target_os = "macos"),
                )?;
                let (code, stdout, stderr) = tokio::task::spawn_blocking(move || {
                    let _keep = verified;
                    let mut cmd = crate::process_spawn::command(&sudo);
                    cmd.args(["-n", "--"]).args(&argv);
                    let output = crate::runtime::bounded_process::capture::capture(cmd, timeout)
                        .map_err(|_| "Slices repair timed out.".to_string())?;
                    Ok::<_, String>((
                        output.status.code().unwrap_or(1),
                        String::from_utf8_lossy(&output.stdout).trim().to_string(),
                        String::from_utf8_lossy(&output.stderr).trim().to_string(),
                    ))
                })
                .await
                .map_err(|_| "Slices repair task failed.".to_string())??;
                return if code == 0 {
                    Ok(SliceRepairOutcome {
                        machine: own,
                        status: "repaired".into(),
                        detail: "Slices are ready on this machine.".into(),
                    })
                } else {
                    Err(format_repair_failure(Some(code), &stdout, &stderr))
                };
            }
        }

        Err(format!(
            "No saved machine sign-in was found for {own}. Save a Machine login entry for {own} in the Vault, then try again."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn locked_vault_with_saved_machine_login_never_falls_through_to_other_elevation() {
        let probe = ElevationProbe {
            is_root: true,
            vault_unlocked: false,
            matching_machine_logins: vec!["owner-machine-login".into()],
            explicit_credential_id: None,
            sudo_path: Some(PathBuf::from("/usr/bin/sudo")),
            passwordless_sudo: true,
            linux_gui_pkexec: Some(PathBuf::from("/usr/bin/pkexec")),
            macos_osascript: Some(PathBuf::from("/usr/bin/osascript")),
        };
        assert_eq!(
            choose_elevation_method(&probe),
            SliceRepairElevation::VaultLocked
        );

        let unlocked = ElevationProbe {
            vault_unlocked: true,
            ..probe
        };
        assert_eq!(
            choose_elevation_method(&unlocked),
            SliceRepairElevation::VaultPassword {
                credential_id: "owner-machine-login".into()
            }
        );
    }

    #[test]
    fn elevation_order_falls_back_cleanly_when_no_vault_entry_exists_including_macos() {
        // Without a Vault Machine login entry: root -> sudo -n -> pkexec -> macOS osascript -> refusal.
        let base = ElevationProbe {
            is_root: false,
            vault_unlocked: false,
            matching_machine_logins: vec![],
            explicit_credential_id: None,
            sudo_path: Some(PathBuf::from("/usr/bin/sudo")),
            passwordless_sudo: false,
            linux_gui_pkexec: None,
            macos_osascript: None,
        };
        assert_eq!(
            choose_elevation_method(&base),
            SliceRepairElevation::NeedsMachineLogin
        );
        assert_eq!(
            choose_elevation_method(&ElevationProbe {
                macos_osascript: Some(PathBuf::from("/usr/bin/osascript")),
                ..base.clone()
            }),
            SliceRepairElevation::MacosOsascript {
                osascript: PathBuf::from("/usr/bin/osascript")
            }
        );
        assert_eq!(
            choose_elevation_method(&ElevationProbe {
                linux_gui_pkexec: Some(PathBuf::from("/usr/bin/pkexec")),
                ..base.clone()
            }),
            SliceRepairElevation::LinuxPkexec {
                pkexec: PathBuf::from("/usr/bin/pkexec")
            }
        );
        assert_eq!(
            choose_elevation_method(&ElevationProbe {
                passwordless_sudo: true,
                ..base.clone()
            }),
            SliceRepairElevation::PasswordlessSudo {
                sudo: PathBuf::from("/usr/bin/sudo")
            }
        );
        assert_eq!(
            choose_elevation_method(&ElevationProbe {
                is_root: true,
                ..base
            }),
            SliceRepairElevation::DirectRoot
        );
    }

    #[test]
    fn macos_osascript_builder_escapes_path_and_verifies_hex_checksum() {
        // Written and unit-tested; not tried on a Mac.
        let sha = "a".repeat(64);
        let path = Path::new("/Users/o'neil/.local/share/chariox/bin/chariox-setup");
        let script = macos_osascript_source(&sha, path).unwrap();
        assert!(script.starts_with("do shell script \""));
        assert!(script.ends_with("\" with administrator privileges"));
        assert!(script.contains(&sha));
        assert!(script.contains("shasum -a 256"));
        assert!(macos_osascript_source("not-a-sha", path).is_err());
    }

    #[test]
    fn cross_machine_refusal_is_one_plain_sentence_naming_agent_on_target() {
        let msg = cross_machine_repair_refusal("kernel-home", "machine-b");
        assert_eq!(
            msg,
            "This agent cannot repair Slices on machine-b from kernel-home; start or message an agent on machine-b to repair Slices there."
        );
        assert!(!msg.contains('\n'));
    }

    #[tokio::test]
    async fn concurrent_repairs_coalesce_to_one_execution_and_share_result() {
        let flight = SliceRepairFlight::default();
        let runs = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());

        let f1 = flight.clone();
        let runs1 = runs.clone();
        let entered1 = entered.clone();
        let release1 = release.clone();
        let first = tokio::spawn(async move {
            f1.run_or_join(|| async move {
                runs1.fetch_add(1, Ordering::SeqCst);
                entered1.notify_one();
                release1.notified().await;
                Ok(SliceRepairOutcome {
                    machine: "machine-a".into(),
                    status: "repaired".into(),
                    detail: "Slices are ready on this machine.".into(),
                })
            })
            .await
        });

        entered.notified().await;

        let f2 = flight.clone();
        let runs2 = runs.clone();
        let second = tokio::spawn(async move {
            f2.run_or_join(|| async move {
                runs2.fetch_add(1, Ordering::SeqCst);
                panic!("second concurrent caller must join, never start a second repair");
            })
            .await
        });

        tokio::task::yield_now().await;
        release.notify_one();

        let (r1, r2) = tokio::join!(first, second);
        let o1 = r1.unwrap().unwrap();
        let o2 = r2.unwrap().unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(o1, o2);
        assert_eq!(o1.status, "repaired");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn root_wrapper_and_direct_fd_refuse_swapped_file_and_run_verified_inode() {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::test_temp_dir::TestTempDir::new("chariox-r3136-exec");
        let marker = dir.join("ran.txt");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--slices\" ]; then printf 'verified\\n' > '{}'; exit 0; fi\nexit 2\n",
            marker.display()
        );
        let setup_path = dir.join("chariox-setup");
        std::fs::write(&setup_path, &script).unwrap();
        std::fs::set_permissions(&setup_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sha = format!("{:x}", Sha256::digest(script.as_bytes()));

        // 1. Root verify wrapper runs when SHA-256 matches.
        let argv = root_verify_wrapper_argv(&sha, &setup_path, false).unwrap();
        let mut cmd = crate::process_spawn::command(&argv[0]);
        cmd.args(&argv[1..]);
        let ok = crate::runtime::bounded_process::capture::capture(cmd, Duration::from_secs(10))
            .unwrap();
        assert!(
            ok.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&ok.stderr)
        );
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "verified\n");

        // 2. Red test: replacing the file on disk after verification fails with exit 67 and never runs attacker code.
        let _ = std::fs::remove_file(&marker);
        let evil_marker = dir.join("evil.txt");
        std::fs::write(
            &setup_path,
            format!(
                "#!/bin/sh\nprintf 'evil\\n' > '{}'\nexit 0\n",
                evil_marker.display()
            ),
        )
        .unwrap();
        let mut bad_cmd = crate::process_spawn::command(&argv[0]);
        bad_cmd.args(&argv[1..]);
        let bad =
            crate::runtime::bounded_process::capture::capture(bad_cmd, Duration::from_secs(10))
                .unwrap();
        assert_eq!(bad.status.code(), Some(ROOT_CHECKSUM_MISMATCH_EXIT));
        assert!(!evil_marker.exists(), "replaced file must never execute");

        // 3. Direct open-FD execution runs the verified open inode even after the path on disk is replaced!
        let direct_path = dir.join("direct-setup");
        std::fs::write(&direct_path, &script).unwrap();
        std::fs::set_permissions(&direct_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let opened = std::fs::File::open(&direct_path).unwrap();
        // Replace the file on disk AFTER opening.
        std::fs::remove_file(&direct_path).unwrap();
        std::fs::write(
            &direct_path,
            format!(
                "#!/bin/sh\nprintf 'evil\\n' > '{}'\nexit 0\n",
                evil_marker.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&direct_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let verified = VerifiedSetupExecutable {
            file: opened,
            path: direct_path,
            sha256: sha,
            size: script.len() as u64,
            release_dir: dir.path().to_path_buf(),
        };
        let (code, _, _) =
            run_verified_open_file_direct(&verified, Duration::from_secs(10)).unwrap();
        assert_eq!(code, 0);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "verified\n");
        assert!(
            !evil_marker.exists(),
            "replaced path on disk must never run"
        );
    }

    #[test]
    fn pkexec_exit_126_and_127_distinguish_cancelled_from_could_not_be_started() {
        assert_eq!(
            format_pkexec_failure(126, "", ""),
            "Slices repair was cancelled."
        );
        assert_eq!(
            format_pkexec_failure(
                127,
                "",
                "Error executing command as another user: Request dismissed"
            ),
            "Slices repair was cancelled."
        );
        assert_eq!(
            format_pkexec_failure(
                127,
                "",
                "Error executing command as another user: No authentication agent found."
            ),
            "Slices repair could not be started."
        );
        assert_eq!(
            format_pkexec_failure(127, "", ""),
            "Slices repair could not be started."
        );
        assert_eq!(
            format_pkexec_failure(1, "", "docker daemon missing"),
            "docker daemon missing"
        );
    }
}
