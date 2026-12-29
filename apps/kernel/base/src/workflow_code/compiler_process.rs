// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Bounded serialized compiler I/O and supervision, shared by isolation backends.
use super::*;
use crate::runtime::bounded_process::BoundedChildExt as _;
use std::io::Read;
#[cfg(any(unix, target_os = "macos"))]
use std::process::Child;
use std::process::ExitStatus;
use std::time::Instant;

#[cfg_attr(any(test, feature = "test-support"), derive(Debug))]
pub struct CompilerProcessOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub cpu_time: Option<Duration>,
}

#[cfg(unix)]
fn try_wait_with_rusage(child: &Child) -> std::io::Result<Option<(ExitStatus, Option<Duration>)>> {
    use std::os::unix::process::ExitStatusExt as _;
    let mut raw_status: libc::c_int = 0;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    loop {
        let pid = unsafe {
            libc::wait4(
                child.id() as libc::pid_t,
                &mut raw_status,
                libc::WNOHANG,
                usage.as_mut_ptr(),
            )
        };
        if pid == 0 {
            return Ok(None);
        }
        if pid > 0 {
            let usage = unsafe { usage.assume_init() };
            return Ok(Some((
                ExitStatus::from_raw(raw_status),
                Some(rusage_cpu_duration(&usage)),
            )));
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

#[cfg(unix)]
fn rusage_cpu_duration(usage: &libc::rusage) -> Duration {
    let to_duration = |tv: libc::timeval| {
        let secs = u64::try_from(tv.tv_sec).unwrap_or(0);
        let micros = u64::try_from(tv.tv_usec).unwrap_or(0);
        Duration::from_secs(secs).saturating_add(Duration::from_micros(micros))
    };
    to_duration(usage.ru_utime).saturating_add(to_duration(usage.ru_stime))
}

fn error(message: impl Into<String>) -> crate::DaemonError {
    crate::DaemonError::LocalTransport {
        operation: "workflow_code.compile",
        message: message.into(),
    }
}

fn read_output(mut stream: impl Read, maximum: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    (&mut stream).take(maximum + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "compiler output exceeds configured limit",
        ));
    }
    Ok(bytes)
}

/// Sampled memory gets headroom above the V8 heap cap for Node's resident
/// baseline and native allocations. Linux and macOS share this one rule.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const NATIVE_MEMORY_ALLOWANCE: u64 = 256 * 1024 * 1024;

/// Memory really used by Bubblewrap and the compiler beneath it. Seccomp denies the compiler
/// new processes, so this is a short chain. Where a host hides it, the sample is zero and the
/// inherited hard limit on writable memory still bounds the compiler.
#[cfg(target_os = "linux")]
fn resident_bytes(leader: u32) -> u64 {
    let mut pending = vec![leader];
    let mut total = 0u64;
    for _ in 0..16 {
        let Some(pid) = pending.pop() else { break };
        total = total.saturating_add(
            crate::runtime::process_health::resident_set_bytes_for_pid(pid).unwrap_or(0),
        );
        if let Ok(children) = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
            pending.extend(
                children
                    .split_whitespace()
                    .filter_map(|child| child.parse::<u32>().ok())
                    .filter(|child| *child > 1),
            );
        }
    }
    total
}

#[cfg(target_os = "macos")]
fn check_memory(
    child: &Child,
    limits: &WorkflowCodeLimitsConfig,
) -> Result<Option<(ExitStatus, Option<Duration>)>, crate::DaemonError> {
    let maximum = limits
        .script_memory_bytes
        .saturating_add(NATIVE_MEMORY_ALLOWANCE);
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
    let status = unsafe {
        libc::proc_pid_rusage(
            child.id() as i32,
            libc::RUSAGE_INFO_V0,
            usage.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        // A child can exit between the wait and the sample. Reap through the
        // single wait4 path and propagate the exit so the loop never re-waits.
        if let Some(exited) =
            try_wait_with_rusage(child).map_err(io_error("workflow_code.compile"))?
        {
            return Ok(Some(exited));
        }
        return Err(error(
            "cannot enforce compiler memory limit on this macOS host",
        ));
    }
    let usage = unsafe { usage.assume_init() };
    if usage.ri_resident_size.max(usage.ri_phys_footprint) > maximum {
        return Err(super::compiler::memory_limit_error(limits));
    }
    Ok(None)
}

fn format_compiler_spawn_error(cause: &std::io::Error) -> String {
    if cause.kind() == std::io::ErrorKind::PermissionDenied {
        #[cfg(target_os = "linux")]
        return format!(
            "isolated workflow-code compiler cannot start its isolation sandbox because this sandbox or host restricts it ({cause}); run outside a nested sandbox (for example, in an unconfined host process or systemd unit) on a host where /usr/bin/bwrap may create user namespaces"
        );
        #[cfg(not(target_os = "linux"))]
        return format!(
            "isolated workflow-code compiler cannot start its isolation sandbox because this sandbox or host restricts it ({cause}); run outside a nested sandbox (for example, in an unconfined host process)"
        );
    }
    format!(
        "failed to start isolated Node workflow-code compiler; verify the host isolation backend: {cause}"
    )
}

pub fn run(
    command: &mut Command,
    input: Vec<u8>,
    limits: &WorkflowCodeLimitsConfig,
    deadline: Instant,
) -> Result<CompilerProcessOutput, crate::DaemonError> {
    if Instant::now() >= deadline {
        return Err(super::compiler::timeout_error());
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|cause| error(format_compiler_spawn_error(&cause)))?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    // Drain pipes while the child runs; neither large serialized input nor output
    // may block the parent past the total deadline.
    let maximum = 16 * 1024 * 1024
        + u64::from(limits.max_schema_bytes)
        + u64::from(limits.max_generated_prompt_bytes);
    std::thread::scope(|scope| {
        let input_writer = scope.spawn(move || stdin.write_all(&input));
        let output_reader = scope.spawn(move || read_output(stdout, maximum));
        let error_reader = scope.spawn(move || read_output(stderr, 64 * 1024));
        let result = (|| loop {
            #[cfg(target_os = "macos")]
            if let Some(exited) = check_memory(&child, limits)? {
                return Ok(exited);
            }
            #[cfg(unix)]
            if let Some(exited) =
                try_wait_with_rusage(&child).map_err(io_error("workflow_code.compile"))?
            {
                return Ok(exited);
            }
            #[cfg(not(unix))]
            if let Some(status) = child
                .try_wait()
                .map_err(io_error("workflow_code.compile"))?
            {
                return Ok((status, None));
            }
            #[cfg(target_os = "linux")]
            if resident_bytes(child.id())
                > limits
                    .script_memory_bytes
                    .saturating_add(NATIVE_MEMORY_ALLOWANCE)
            {
                return Err(super::compiler::memory_limit_error(limits));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(super::compiler::timeout_error());
            }
            #[cfg(unix)]
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
            #[cfg(not(unix))]
            child
                .wait_timeout(remaining.min(Duration::from_millis(5)))
                .map_err(io_error("workflow_code.compile"))?;
        })();
        if result.is_err() && child.id() > 1 {
            let _ = child.kill();
            let _ = child.bounded_wait();
        }
        let written = input_writer
            .join()
            .map_err(|_| error("compiler input thread failed"))?;
        let stdout = output_reader
            .join()
            .map_err(|_| error("compiler output thread failed"))?;
        let stderr = error_reader
            .join()
            .map_err(|_| error("compiler error thread failed"))?;
        let (status, cpu_time) = result?;
        let stdout = stdout.map_err(io_error("workflow_code.compile"))?;
        let stderr = stderr.map_err(io_error("workflow_code.compile"))?;
        // On launch failure, report the isolated process error instead of its
        // secondary closed-stdin error.
        if status.success() {
            written.map_err(io_error("workflow_code.compile"))?;
        }
        Ok(CompilerProcessOutput {
            status,
            stdout,
            stderr,
            cpu_time,
        })
    })
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;

    #[test]
    fn row253_wait4_reaps_exited_child_once_with_rusage() {
        let mut command = crate::process_spawn::command("/bin/sh");
        command.args(["-c", "exit 0"]);
        let output = run(
            &mut command,
            Vec::new(),
            &WorkflowCodeLimitsConfig::default(),
            Instant::now() + Duration::from_secs(5),
        )
        .expect("exited child must reap cleanly without ECHILD");
        assert!(output.status.success());
        assert!(output.cpu_time.is_some());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn row253_macos_check_memory_propagates_exited_child_status() {
        let child = crate::process_spawn::command("/bin/sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let exited = loop {
            if let Some(exited) =
                check_memory(&child, &WorkflowCodeLimitsConfig::default()).unwrap()
            {
                break exited;
            }
            assert!(Instant::now() < deadline, "child should exit");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(exited.0.success());
        assert!(exited.1.is_some());
    }

    #[test]
    fn macos_compiler_memory_monitor_bounds_native_allocations() {
        let node = discover_workflow_code_node_path().unwrap();
        let limits = WorkflowCodeLimitsConfig {
            script_memory_bytes: 64 * 1024 * 1024,
            script_timeout_ms: 5_000,
            ..WorkflowCodeLimitsConfig::default()
        };
        let mut command =
            super::super::compiler_isolation::compiler_command(&node, &limits).unwrap();
        let diagnostic = include_str!("compiler_native_memory_test.mjs");
        command.args([
            "--disable-wasm-trap-handler",
            "--input-type=module",
            "-e",
            &diagnostic,
        ]);
        let result = run(
            &mut command,
            Vec::new(),
            &limits,
            Instant::now() + Duration::from_secs(5),
        );
        assert!(result.unwrap_err().to_string().contains("memory limit"));
    }
}

#[cfg(test)]
mod spawn_error_tests {
    use super::*;

    #[test]
    fn row97_compiler_spawn_permission_denied_explains_sandbox_cause_and_where_to_run() {
        let eperm = std::io::Error::from_raw_os_error(libc::EPERM);
        let message = format_compiler_spawn_error(&eperm);
        assert!(
            message.contains("this sandbox or host restricts it"),
            "missing cause in: {message}"
        );
        assert!(
            message.contains("run outside a nested sandbox"),
            "missing where-to-run in: {message}"
        );
        #[cfg(target_os = "linux")]
        assert!(
            message.contains("on a host where /usr/bin/bwrap may create user namespaces"),
            "missing Linux bwrap note in: {message}"
        );
        let not_found = std::io::Error::new(std::io::ErrorKind::NotFound, "missing binary");
        let other = format_compiler_spawn_error(&not_found);
        assert!(other.starts_with("failed to start isolated Node workflow-code compiler"));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_memory_tests {
    use super::*;

    fn run_script(script: &str) -> Result<CompilerProcessOutput, crate::DaemonError> {
        let node = discover_workflow_code_node_path().expect("real Node required");
        let limits = WorkflowCodeLimitsConfig::default();
        let mut command =
            super::super::compiler_isolation::compiler_command(&node, &limits).unwrap();
        command.args(["--disable-wasm-trap-handler", "--input-type=module", "-e"]);
        run(
            command.arg(script),
            Vec::new(),
            &limits,
            Instant::now() + Duration::from_secs(30),
        )
    }

    // Row 2177: the heap flag does not see these two. The kernel stops them on every Node.
    #[test]
    fn row2177_linux_compiler_memory_outside_the_script_heap_is_stopped() {
        if !crate::test_support::has_unshared_user_namespace() {
            return;
        }
        for script in [
            "const a = []; for (;;) a.push(Buffer.allocUnsafeSlow(1 << 20).fill(1))",
            "const a = []; for (;;) { const m = new WebAssembly.Memory({initial: 1600, maximum: 1600}); new Uint8Array(m.buffer).fill(1); a.push(m) }",
        ] {
            let stopped = run_script(script).map(|output| output.status.to_string());
            assert!(
                matches!(&stopped, Err(error) if error.to_string().contains("memory limit")),
                "{script}: {stopped:?}"
            );
        }
    }

    // Row 2177: what Node only reserves must not count, on any Node version.
    #[test]
    fn row2177_linux_compiler_limits_writable_memory_and_not_address_space() {
        if !crate::test_support::has_unshared_user_namespace() {
            return;
        }
        let node = discover_workflow_code_node_path().expect("real Node required");
        let limits = WorkflowCodeLimitsConfig::default();
        let mut child = super::super::compiler_isolation::compiler_command(&node, &limits)
            .unwrap()
            .args(["-e", "setTimeout(() => {}, 5000)"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Limits are set before Bubblewrap starts and every process beneath it inherits them.
        let inherited = std::fs::read_to_string(format!("/proc/{}/limits", child.id()));
        let _ = child.kill();
        let _ = child.bounded_wait();
        let inherited = inherited.unwrap();
        let soft = |name: &str| {
            inherited
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .and_then(|rest| rest.split_whitespace().next())
                .map(str::to_owned)
        };
        let writable = limits.script_memory_bytes + 1024 * 1024 * 1024;
        assert_eq!(soft("Max data size"), Some(writable.to_string()));
        assert_eq!(soft("Max address space").as_deref(), Some("unlimited"));
    }
}
