// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::runtime::bounded_process::BoundedChildExt as _;

/// MP-08/MP-11: amaro 1.1.5, byte-identical to official Node 22.22.1's type
/// stripper. It runs inside the isolated compiler for every Node build.
pub const TYPESCRIPT_STRIPPER: &str = include_str!("../../../vendor/amaro/index.js");

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static TEST_CPU_LIMIT_SECONDS_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(any(test, feature = "test-support"))]
pub struct CpuLimitSecondsOverrideGuard {
    previous: Option<u64>,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for CpuLimitSecondsOverrideGuard {
    fn drop(&mut self) {
        TEST_CPU_LIMIT_SECONDS_OVERRIDE.with(|cell| cell.set(self.previous));
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn override_cpu_limit_seconds_for_test(seconds: u64) -> CpuLimitSecondsOverrideGuard {
    let previous = TEST_CPU_LIMIT_SECONDS_OVERRIDE.with(|cell| cell.replace(Some(seconds.max(1))));
    CpuLimitSecondsOverrideGuard { previous }
}

pub fn cpu_limit_seconds(limits: &WorkflowCodeLimitsConfig) -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(seconds) = TEST_CPU_LIMIT_SECONDS_OVERRIDE.with(std::cell::Cell::get) {
        return seconds;
    }
    limits.script_timeout_ms.div_ceil(1000).max(1)
}

// The shorthand belongs to workflow source only. Stored workflows and clients still see
// the same revisioned module/config pair as any other entry gate.
fn parse_compiler_output(text: &str) -> serde_json::Result<WorkflowCodeCompilerOutput> {
    use serde::de::Error;
    let mut output: serde_json::Value = serde_json::from_str(text)?;
    if let Some(gate) = output.pointer_mut("/definition/workflow/gate") {
        if let Some(config) = gate.as_object_mut().filter(|g| g.contains_key("when")) {
            let definition = chariox_app_runtime::workflow_gate::when::definition(std::mem::take(config))
                .map_err(|e| serde_json::Error::custom(format!(
                    "invalid workflow gate ({e}): use when with a trigger kind or nonempty data fields"
                )))?;
            *gate = serde_json::to_value(definition)?;
        }
    }
    serde_json::from_value(output)
}

fn exited_due_to_cpu_cap(
    status: std::process::ExitStatus,
    cpu_time: Option<Duration>,
    cpu_limit_seconds: u64,
) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if status.signal() == Some(libc::SIGXCPU) || status.code() == Some(128 + libc::SIGXCPU) {
            return true;
        }
        if status.signal() == Some(libc::SIGKILL) || status.code() == Some(128 + libc::SIGKILL) {
            let threshold_ms = u128::from(cpu_limit_seconds)
                .saturating_mul(1000)
                .saturating_sub(100);
            return cpu_time.is_some_and(|used| used.as_millis() >= threshold_ms);
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = (status, cpu_time, cpu_limit_seconds);
        false
    }
}

pub fn compile_workflow_code_javascript(
    node_path: impl AsRef<Path>,
    source: &str,
    limits: &WorkflowCodeLimitsConfig,
) -> Result<WorkflowCodeCompileResult, crate::DaemonError> {
    compile_workflow_code_source_with_schema_import_root(
        node_path,
        source,
        WorkflowCodeLanguage::JavaScript,
        limits,
        None,
    )
}

pub fn compile_workflow_code_javascript_with_parameters(
    node_path: impl AsRef<Path>,
    source: &str,
    limits: &WorkflowCodeLimitsConfig,
    parameters: &BTreeMap<String, Value>,
) -> Result<WorkflowCodeCompileResult, crate::DaemonError> {
    compile_workflow_code_source_with_parameters_and_schema_import_root(
        node_path,
        source,
        WorkflowCodeLanguage::JavaScript,
        limits,
        parameters,
        None,
    )
}

pub fn compile_workflow_code_javascript_with_schema_import_root(
    node_path: impl AsRef<Path>,
    source: &str,
    limits: &WorkflowCodeLimitsConfig,
    schema_import_root: Option<&Path>,
) -> Result<WorkflowCodeCompileResult, crate::DaemonError> {
    compile_workflow_code_source_with_schema_import_root(
        node_path,
        source,
        WorkflowCodeLanguage::JavaScript,
        limits,
        schema_import_root,
    )
}

pub fn compile_workflow_code_source_with_schema_import_root(
    node_path: impl AsRef<Path>,
    source: &str,
    language: WorkflowCodeLanguage,
    limits: &WorkflowCodeLimitsConfig,
    schema_import_root: Option<&Path>,
) -> Result<WorkflowCodeCompileResult, crate::DaemonError> {
    compile_workflow_code_source_with_parameters_and_schema_import_root(
        node_path,
        source,
        language,
        limits,
        &BTreeMap::new(),
        schema_import_root,
    )
}

pub fn compile_workflow_code_source_with_parameters_and_schema_import_root(
    node_path: impl AsRef<Path>,
    source: &str,
    language: WorkflowCodeLanguage,
    limits: &WorkflowCodeLimitsConfig,
    parameters: &BTreeMap<String, Value>,
    schema_import_root: Option<&Path>,
) -> Result<WorkflowCodeCompileResult, crate::DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    compile_gate_for_test::pause(source);
    let mut imports = super::compiler_isolation::SchemaImports::new(schema_import_root)?;
    let started = std::time::Instant::now();
    let total_timeout = Duration::from_millis(limits.script_timeout_ms);
    // Caller-selected paths are never executed on the home kernel.
    let _ = node_path;
    let node = discover_workflow_code_node_path()?;
    let max_old_space_mb = u64::max(16, limits.script_memory_bytes.div_ceil(1024 * 1024));
    let mut command = super::compiler_isolation::compiler_command(&node, limits)?;
    command
        .arg(format!("--max-old-space-size={max_old_space_mb}"))
        .arg("--disable-wasm-trap-handler")
        .arg("--input-type=module")
        .arg("-e")
        .arg(NODE_WORKFLOW_CODE_COMPILER);
    // Declarative evaluation has no external effects. Resolve serialized schema
    // requests and replay with that approved data, sharing one total deadline
    // and the prepared private runtime boundary.
    const MAX_SCHEMA_RESOLUTION_ROUNDS: usize = 32;
    for round in 0..=MAX_SCHEMA_RESOLUTION_ROUNDS {
        let remaining = total_timeout.saturating_sub(started.elapsed()).as_millis() as u64;
        if remaining == 0 {
            return Err(timeout_error());
        }
        let run_limits = WorkflowCodeLimitsConfig {
            script_timeout_ms: remaining,
            ..limits.clone()
        };
        let input = serde_json::to_vec(&WorkflowCodeCompilerInput {
            source,
            language: language.compiler_name(),
            timeout_ms: run_limits.script_timeout_ms,
            parameters,
            schema_files: imports.files.as_ref(),
            schema_errors: &imports.errors,
            typescript_stripper: (language == WorkflowCodeLanguage::TypeScript)
                .then_some(TYPESCRIPT_STRIPPER),
        })
        .map_err(|error| crate::DaemonError::LocalTransport {
            operation: "workflow_code.compile",
            message: format!("failed to serialize workflow-code compiler input: {error}"),
        })?;
        let output = super::compiler_process::run(
            &mut command,
            input,
            &run_limits,
            started + total_timeout,
        )?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            let cpu_seconds = cpu_limit_seconds(limits);
            if exited_due_to_cpu_cap(output.status, output.cpu_time, cpu_seconds) {
                crate::logging::warn_with_fields(
                    "workflow_code.compile",
                    "workflow-code compiler exceeded CPU cap",
                    serde_json::json!({
                        "cap": "RLIMIT_CPU",
                        "cpu_limit_seconds": cpu_seconds,
                        "script_timeout_ms": limits.script_timeout_ms,
                        "status": output.status.to_string(),
                        "cpu_time_ms": output.cpu_time.map(|used| used.as_millis() as u64),
                    }),
                );
                return Err(crate::DaemonError::WorkflowCodeCpuLimitExceeded {
                    cpu_limit_seconds: cpu_seconds,
                });
            }
            return Err(compiler_exit_error(output.status, &stderr, &stdout, limits));
        }

        let compiler_output = parse_compiler_output(stdout.trim()).map_err(|error| {
            let error = error.to_string();
            // Skills v2 removed the skill grant; a script written before that still names one.
            let next_step = if error.contains("unknown variant `skill`") {
                ": delete the old entry and republish the script without the skill"
            } else {
                ""
            };
            crate::DaemonError::LocalTransport {
                operation: "workflow_code.compile",
                message: format!(
                    "failed to parse Node workflow-code compiler output: {error}{next_step}"
                ),
            }
        })?;
        if !compiler_output.schema_requests.is_empty() {
            if round == MAX_SCHEMA_RESOLUTION_ROUNDS {
                break;
            }
            imports.load(compiler_output.schema_requests, limits)?;
            continue;
        }
        let logs = compiler_output.logs.unwrap_or_default();
        if !compiler_output.ok {
            // The script's own process saw the limit first.
            let error = compiler_output.error.as_deref().unwrap_or_default();
            if error == BUFFER_REFUSED {
                return Err(memory_limit_error(limits));
            }
            if error.starts_with("Script execution timed out after ") || error == ASYNC_TIMEOUT {
                return Err(timeout_error());
            }
            return Err(crate::DaemonError::LocalTransport {
                operation: "workflow_code.compile",
                message: compiler_output
                    .error
                    .unwrap_or_else(|| "workflow-code script failed".to_string()),
            });
        }
        let definition =
            compiler_output
                .definition
                .ok_or_else(|| crate::DaemonError::LocalTransport {
                    operation: "workflow_code.compile",
                    message: "Node workflow-code compiler did not return a definition".to_string(),
                })?;
        let source_spans = compiler_output.source_spans;
        let mut validation = definition.validate_with_limits(limits);
        attach_workflow_code_diagnostic_spans(&mut validation, &source_spans);
        return Ok(WorkflowCodeCompileResult {
            definition,
            validation,
            logs,
            source_sha256: super::sha256_hex(source.as_bytes()),
            source_spans,
        });
    }
    Err(crate::DaemonError::LocalTransport {
        operation: "workflow_code.compile",
        message: "schema imports exceed configured resolution limit".into(),
    })
}

fn is_bwrap_namespace_denial(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    let mentions_bwrap_namespace = lower.contains("bwrap:")
        && (lower.contains("namespace") || lower.contains("uid map") || lower.contains("gid map"));
    let mentions_denial = lower.contains("operation not permitted")
        || lower.contains("permission denied")
        || lower.contains("no permissions to create");
    mentions_bwrap_namespace && mentions_denial
}

/// The compiler runtime's text for a script that still waits at its deadline.
const ASYNC_TIMEOUT: &str = "workflow-code script exceeded configured timeout";
/// V8's text when it gets no memory for a buffer.
const BUFFER_REFUSED: &str = "Array buffer allocation failed";

pub fn timeout_error() -> crate::DaemonError {
    crate::DaemonError::WorkflowCodeCompilerStopped {
        message: "the workflow script did not finish before its timeout; remove the wait or loop that does not end, or raise workflow.code.script_timeout_ms in the settings and restart the kernel".into(),
    }
}

pub fn memory_limit_error(limits: &WorkflowCodeLimitsConfig) -> crate::DaemonError {
    crate::DaemonError::WorkflowCodeCompilerStopped {
        message: format!(
            "the workflow script went over its memory limit of {} MB; make it smaller, or raise workflow.code.script_memory_bytes in the settings and restart the kernel",
            (limits.script_memory_bytes / (1024 * 1024)).max(1)
        ),
    }
}

/// One sentence that says what happened and what to do. Node's own output (a native stack
/// trace, for example) helps nobody there, so it goes to the kernel log.
fn compiler_exit_error(
    status: std::process::ExitStatus,
    stderr: &str,
    stdout: &str,
    limits: &WorkflowCodeLimitsConfig,
) -> crate::DaemonError {
    // Node's exit code for a top-level await that can never settle.
    const UNSETTLED_AWAIT: i32 = 13;
    let stderr = stderr.trim();
    if let Some(message) = bubblewrap_failure(status, stderr) {
        return crate::DaemonError::LocalTransport {
            operation: "workflow_code.compile",
            message,
        };
    }
    crate::logging::warn_with_fields(
        "workflow_code.compile",
        "workflow-code compiler stopped without an answer",
        serde_json::json!({
            "status": status.to_string(),
            "stderr": stderr.chars().take(8 * 1024).collect::<String>(),
            "stdout": stdout.trim().chars().take(1024).collect::<String>(),
        }),
    );
    if ["heap out of memory", "std::bad_alloc", BUFFER_REFUSED]
        .iter()
        .any(|sign| stderr.contains(sign))
    {
        return memory_limit_error(limits);
    }
    crate::DaemonError::WorkflowCodeCompilerStopped {
        message: if status.code() == Some(UNSETTLED_AWAIT) {
            "the workflow script waits for something that never finishes; remove that wait and try again"
        } else {
            "Node stopped before it finished reading the workflow script; try again, and if it happens again, the kernel log says why under workflow_code.compile"
        }
        .into(),
    }
}

/// Bubblewrap could not set up the isolation: the host needs a change, not the script.
fn bubblewrap_failure(status: std::process::ExitStatus, stderr_trimmed: &str) -> Option<String> {
    if is_bwrap_namespace_denial(stderr_trimmed) {
        return Some(format!(
            "isolated workflow-code compiler requires Linux Bubblewrap user namespaces, which this sandbox or host restricts ({stderr_trimmed}); run outside a nested sandbox (for example, in an unconfined host process or systemd unit) on a host where /usr/bin/bwrap may create user namespaces"
        ));
    }
    stderr_trimmed.starts_with("bwrap:").then(|| {
        format!("isolated workflow-code compiler could not start with status {status}: {stderr_trimmed}")
    })
}

/// Holds a compilation whose source contains an installed marker until the test
/// releases it, so authority rechecks after a compiler wait are deterministic.
#[cfg(any(test, feature = "test-support"))]
pub mod compile_gate_for_test {
    use std::sync::{mpsc, Mutex};
    use tokio::sync::oneshot;

    type Gate = (String, oneshot::Sender<()>, mpsc::Receiver<()>);
    static GATES: Mutex<Vec<Gate>> = Mutex::new(Vec::new());

    /// Returns a started signal and the release handle (dropping it also releases).
    pub fn install(marker: &str) -> (oneshot::Receiver<()>, mpsc::Sender<()>) {
        let (started, started_rx) = oneshot::channel();
        let (release, release_rx) = mpsc::channel();
        GATES
            .lock()
            .unwrap()
            .push((marker.to_string(), started, release_rx));
        (started_rx, release)
    }

    pub fn pause(source: &str) {
        let gate = {
            let mut gates = GATES.lock().unwrap();
            let index = gates
                .iter()
                .position(|(marker, ..)| source.contains(marker.as_str()));
            index.map(|index| gates.remove(index))
        };
        if let Some((_, started, release)) = gate {
            let _ = started.send(());
            let _ = release.recv();
        }
    }
}

/// A hung Node is told apart from a slow one by time alone, so the window must
/// outlast a loaded host: `node --version` took over a second at load 130.
const NODE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const NODE_DISCOVERY_DEADLINE: Duration = Duration::from_secs(15);

pub fn discover_workflow_code_node_path() -> Result<PathBuf, crate::DaemonError> {
    discover_node_path(
        env::var_os("NODE"),
        NODE_PROBE_TIMEOUT,
        NODE_DISCOVERY_DEADLINE,
    )
}

fn is_native_compiler_binary(path: &Path) -> bool {
    use std::io::Read as _;
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        let mut header = [0u8; 6];
        if file.read_exact(&mut header).is_err() {
            return false;
        }
        // Match compiler_linux.rs: isolated compilation runs /usr/bin/ldd and inspects
        // ELF segments, so #! wrapper scripts cannot run inside the bwrap sandbox.
        &header[..4] == b"\x7fELF" && [1, 2].contains(&header[4]) && [1, 2].contains(&header[5])
    }
    #[cfg(target_os = "macos")]
    {
        let mut header = [0u8; 4];
        if file.read_exact(&mut header).is_err() {
            return false;
        }
        // Match compiler_macho.rs: isolated compilation parses 64-bit thin or
        // universal Mach-O binaries, so #! wrapper scripts cannot run in Seatbelt.
        let le = u32::from_le_bytes(header);
        let be = u32::from_be_bytes(header);
        le == 0xfeed_facf || matches!(be, 0xcafe_babe | 0xcafe_babf)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let mut header = [0u8; 2];
        if file.read_exact(&mut header).is_err() {
            return false;
        }
        &header != b"#!"
    }
}

fn probe_responsive_node(candidate: &Path, timeout: Duration) -> bool {
    let Ok(mut child) = crate::process_spawn::command(candidate)
        .env_clear()
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if child
        .wait_timeout(timeout)
        .is_ok_and(|status| status.is_some_and(|status| status.success()))
    {
        return true;
    }
    if child.id() > 1 {
        let _ = child.kill();
        let _ = child.bounded_wait();
    }
    false
}

fn discover_node_path(
    configured: Option<std::ffi::OsString>,
    probe_timeout: Duration,
    discovery_deadline: Duration,
) -> Result<PathBuf, crate::DaemonError> {
    let mut candidates = Vec::new();
    if let Some(path) = configured {
        candidates.push(PathBuf::from(path));
    }
    candidates.extend([
        PathBuf::from("/opt/homebrew/bin/node"),
        PathBuf::from("/usr/local/bin/node"),
        PathBuf::from("/usr/bin/node"),
    ]);
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            candidates.push(dir.join("node"));
        }
    }
    discover_node_from_candidates(candidates, probe_timeout, discovery_deadline)
}

fn discover_node_from_candidates(
    mut candidates: Vec<PathBuf>,
    probe_timeout: Duration,
    discovery_deadline: Duration,
) -> Result<PathBuf, crate::DaemonError> {
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|candidate| seen.insert(candidate.clone()));
    let deadline = std::time::Instant::now() + discovery_deadline;
    for candidate in candidates {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        if !is_native_compiler_binary(&candidate) {
            continue;
        }
        if probe_responsive_node(&candidate, remaining.min(probe_timeout)) {
            return Ok(candidate);
        }
    }
    Err(crate::DaemonError::LocalTransport {
        operation: "workflow_code.compile",
        message: "could not find responsive Node.js for workflow-code compilation; set the kernel NODE environment variable to a native Node binary".into(),
    })
}

#[cfg(unix)]
#[test]
fn node_discovery_preserves_the_explicit_runtime_override() {
    use std::os::unix::fs::symlink;
    // Never set the process-wide NODE: parallel compiler tests discover Node too.
    let real_node = discover_workflow_code_node_path().expect("real Node required");
    let worktree = crate::test_support::TestWorktree::new("node-discovery-override");
    let node = worktree.path().join("configured-node");
    symlink(&real_node, &node).unwrap();
    assert_eq!(
        discover_node_path(
            Some(node.clone().into()),
            NODE_PROBE_TIMEOUT,
            NODE_DISCOVERY_DEADLINE
        )
        .unwrap(),
        node
    );
}

/// A Node that is only slow (a loaded host) is found; one that never answers
/// is still skipped, and discovery still ends with the error.
#[cfg(unix)]
#[test]
fn node_discovery_waits_for_a_slow_node_but_still_skips_a_hung_one() {
    use std::os::unix::fs::PermissionsExt;
    let worktree = crate::test_support::TestWorktree::new("node-discovery-slow");
    let script = |name: &str, body: &str| {
        let path = worktree.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    };
    let slow = script("slow-node", "exec sleep 0.8");
    assert!(
        probe_responsive_node(&slow, NODE_PROBE_TIMEOUT),
        "a Node that needs 800 ms under load is responsive"
    );
    let hung = script("hung-node", "exec sleep 30");
    let started = std::time::Instant::now();
    assert!(
        !probe_responsive_node(&hung, Duration::from_millis(200)),
        "a Node that never answers is not responsive"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[cfg(unix)]
#[test]
fn row2515_node_discovery_skips_shell_wrapper_scripts_and_selects_native_binary() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let real_node = discover_workflow_code_node_path().expect("real Node required");
    let worktree = crate::test_support::TestWorktree::new("node-discovery-wrapper");
    let wrapper = worktree.path().join("node-wrapper");
    std::fs::write(&wrapper, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let wrapper_link = worktree.path().join("node-wrapper-link");
    symlink(&wrapper, &wrapper_link).unwrap();
    let native_link = worktree.path().join("node-native-link");
    symlink(&real_node, &native_link).unwrap();

    assert!(!is_native_compiler_binary(worktree.path()));
    assert!(!is_native_compiler_binary(&worktree.path().join("missing")));
    assert!(!is_native_compiler_binary(&wrapper));
    assert!(!is_native_compiler_binary(&wrapper_link));
    assert!(is_native_compiler_binary(&native_link));

    let found = discover_node_from_candidates(
        vec![wrapper.clone(), wrapper_link.clone(), native_link.clone()],
        NODE_PROBE_TIMEOUT,
        NODE_DISCOVERY_DEADLINE,
    )
    .unwrap();
    assert_eq!(found, native_link);

    assert!(discover_node_from_candidates(
        vec![wrapper.clone(), wrapper_link],
        NODE_PROBE_TIMEOUT,
        NODE_DISCOVERY_DEADLINE,
    )
    .is_err());

    let fallback = discover_node_path(
        Some(wrapper.clone().into()),
        NODE_PROBE_TIMEOUT,
        NODE_DISCOVERY_DEADLINE,
    )
    .unwrap();
    assert_ne!(fallback, wrapper);
    assert!(is_native_compiler_binary(&fallback));
}

#[cfg(unix)]
#[test]
fn row253_exited_due_to_cpu_cap_distinguishes_rlimit_cpu_from_other_kills() {
    use std::os::unix::process::ExitStatusExt as _;
    let sigxcpu = std::process::ExitStatus::from_raw(libc::SIGXCPU);
    let bwrap_sigxcpu = std::process::ExitStatus::from_raw((128 + libc::SIGXCPU) << 8);
    let bwrap_sigkill = std::process::ExitStatus::from_raw((128 + libc::SIGKILL) << 8);
    let exit_one = std::process::ExitStatus::from_raw(1 << 8);

    assert!(exited_due_to_cpu_cap(sigxcpu, None, 2));
    assert!(exited_due_to_cpu_cap(bwrap_sigxcpu, None, 2));
    assert!(exited_due_to_cpu_cap(
        bwrap_sigkill,
        Some(Duration::from_millis(2_000)),
        2
    ));
    assert!(
        !exited_due_to_cpu_cap(bwrap_sigkill, Some(Duration::from_millis(120)), 2),
        "instant SIGKILL / OOM with tiny CPU usage must not be misclassified as CPU cap"
    );
    assert!(!exited_due_to_cpu_cap(
        exit_one,
        Some(Duration::from_millis(5_000)),
        2
    ));
}

#[cfg(unix)]
#[test]
fn row97_compiler_exit_error_explains_bwrap_namespace_denial_and_where_to_run() {
    use std::os::unix::process::ExitStatusExt as _;
    let exit_one = std::process::ExitStatus::from_raw(1 << 8);
    for stderr in [
        "bwrap: Creating new namespace failed: Operation not permitted\n",
        "bwrap: No permissions to create a new namespace, likely because the kernel does not allow non-privileged user namespaces.\n",
        "bwrap: setting up uid map: Permission denied\n",
    ] {
        let message =
            compiler_exit_error(exit_one, stderr, "", &WorkflowCodeLimitsConfig::default())
                .to_string();
        assert!(
            message.contains("Bubblewrap user namespaces"),
            "missing cause in: {message}"
        );
        assert!(
            message.contains("unconfined host process or systemd unit"),
            "missing where-to-run guidance in: {message}"
        );
        assert!(
            message.contains("on a host where /usr/bin/bwrap may create user namespaces"),
            "missing bwrap host requirement in: {message}"
        );
        assert!(
            !message.contains("install-root.sh"),
            "must not point to unrelated browser AppArmor installer: {message}"
        );
        assert!(
            message.contains(stderr.trim()),
            "missing underlying bwrap detail in: {message}"
        );
    }
}

#[cfg(unix)]
#[test]
fn row2177_compiler_exit_error_is_one_plain_sentence_with_a_next_step() {
    use std::os::unix::process::ExitStatusExt as _;
    let limits = WorkflowCodeLimitsConfig::default();
    let watchdog = "#  /compiler/node[2]: node::Watchdog::Watchdog(v8::Isolate*, uint64_t, bool*) at ../src/node_watchdog.cc:65\n#  Assertion failed: (0) == (rc)\n\n----- Native stack trace -----\n\n 1: 0x93a9b0  [/compiler/node]";
    let heap = "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory\n----- Native stack trace -----";
    for (code, stderr, start, next) in [
        (
            134,
            watchdog,
            "Node stopped before",
            "the kernel log says why",
        ),
        (
            134,
            heap,
            "the workflow script went over its memory limit of 256 MB",
            "make it smaller",
        ),
        (
            134,
            "terminate called after throwing an instance of 'std::bad_alloc'",
            "the workflow script went over",
            "make it smaller",
        ),
        (
            13,
            "Warning: Detected unsettled top-level await",
            "the workflow script waits for something that never finishes",
            "remove that wait",
        ),
    ] {
        let error = compiler_exit_error(
            std::process::ExitStatus::from_raw(code << 8),
            stderr,
            "partial",
            &limits,
        );
        let read = crate::transport::kernel_protocol::map_kernel_error(&error);
        assert_eq!(read.code, "workflow_code_compiler_stopped");
        for text in [read.message, crate::error::runtime_tool::message(&error)] {
            assert!(text.starts_with(start) && text.contains(next), "{text}");
            assert!(
                !text.contains("stack trace")
                    && !text.contains("exit status")
                    && !text.contains('\n'),
                "raw output must stay in the log: {text}"
            );
        }
    }
}
