//! Bounded offline compiler/identity subprocesses owned by the kernel.
use super::*;
use std::{
    os::unix::process::ExitStatusExt,
    process::{Child, ExitStatus},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

struct OwnedChild(Option<Child>);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            if child.id() > 1 {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}
/// A question without App code: who a worker is, which version a Node.js has. Far more than
/// either needs, and far less than the person's start may take in all.
const ANSWER_TIME: Duration = Duration::from_secs(30);
const COMPILE_TIME: Duration = Duration::from_secs(120);

/// Ended from outside, as by a kernel short of memory. A worker that crashes ends by itself.
fn ended_from_outside(status: ExitStatus) -> bool {
    matches!(status.signal(), Some(libc::SIGKILL | libc::SIGTERM))
}

/// Asks an installed worker who it is. No App code or App file takes part, so a worker that
/// cannot be started, ends with an error or answers nothing readable is a broken installation,
/// never a fault of the App that waits for it. One that is not given the time or is ended from
/// outside is neither: `Interrupted`. A machine short of resources stays an I/O error.
pub(in crate::worker_process) fn identity<T: serde::de::DeserializeOwned>(
    program: &Path,
    args: &[&str],
) -> Result<T, AotError> {
    identity_within(program, args, ANSWER_TIME)
}

fn identity_within<T: serde::de::DeserializeOwned>(
    program: &Path,
    args: &[&str],
    time: Duration,
) -> Result<T, AotError> {
    use std::io::ErrorKind;
    let output = run_within(program, args, &[], 16 * 1024, time).map_err(|error| match error {
        AotError::Compile(reason) => AotError::BrokenRuntime(reason),
        AotError::Limit => AotError::BrokenRuntime("its answer is too long".into()),
        AotError::Io(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::PermissionDenied
            ) || error.raw_os_error() == Some(libc::ENOEXEC) =>
        {
            AotError::BrokenRuntime(error.to_string())
        }
        other => other,
    })?;
    serde_json::from_slice(&output)
        .map_err(|_| AotError::BrokenRuntime("its answer is not readable".into()))
}

/// Whether a program answers this question at all.
pub(in crate::worker_process) fn answers(program: &Path, args: &[&str]) -> bool {
    run_within(program, args, &[], 1024, ANSWER_TIME).is_ok()
}

pub(in crate::worker_process) fn run(
    program: &Path,
    args: &[&str],
    input: &[u8],
    limit: usize,
) -> Result<Vec<u8>, AotError> {
    run_within(program, args, input, limit, COMPILE_TIME).map_err(|error| match error {
        AotError::Interrupted(reason) => AotError::Compile(reason),
        other => other,
    })
}

fn run_within(
    program: &Path,
    args: &[&str],
    input: &[u8],
    limit: usize,
    time: Duration,
) -> Result<Vec<u8>, AotError> {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut owned = OwnedChild(Some(child));
    let child = owned.0.as_mut().unwrap();
    let stdout = child.stdout.take().ok_or(AotError::Incompatible)?;
    let stderr = child.stderr.take().ok_or(AotError::Incompatible)?;
    let exceeded = Arc::new(AtomicBool::new(false));
    let overflow = exceeded.clone();
    let output = thread::Builder::new()
        .name("app-compiler-output".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(limit as u64 + 1).read_to_end(&mut bytes)?;
            overflow.store(bytes.len() > limit, Ordering::Release);
            Ok::<_, std::io::Error>(bytes)
        })?;
    let errors = thread::Builder::new()
        .name("app-compiler-errors".into())
        .spawn(move || {
            let mut stderr = stderr;
            let mut bytes = Vec::new();
            Read::by_ref(&mut stderr)
                .take(4096)
                .read_to_end(&mut bytes)?;
            std::io::copy(&mut stderr, &mut std::io::sink())?;
            Ok::<_, std::io::Error>(bytes)
        })?;
    let stdin = child.stdin.take().ok_or(AotError::Incompatible)?;
    let input = input.to_owned();
    let deadline = Instant::now() + time;
    let writer = thread::Builder::new()
        .name("app-compiler-input".into())
        .spawn(move || {
            let mut stdin = stdin;
            stdin.write_all(&input)
        })?;
    let status = loop {
        if exceeded.load(Ordering::Acquire) {
            return Err(AotError::Limit);
        }
        if Instant::now() >= deadline {
            return Err(AotError::Interrupted(
                "offline compilation timed out; retry with the current runtime".into(),
            ));
        }
        if let Some(status) = owned.0.as_mut().unwrap().try_wait()? {
            // try_wait reaped this PID. The drop guard must never signal it.
            owned.0.take();
            break status;
        }
        thread::sleep(Duration::from_millis(20));
    };
    if ended_from_outside(status) {
        return Err(AotError::Interrupted("it was ended from outside".into()));
    }
    writer
        .join()
        .map_err(|_| AotError::Compile("compiler input writer stopped".into()))??;
    let bytes = output
        .join()
        .map_err(|_| AotError::Compile("compiler output reader stopped".into()))??;
    let errors = errors
        .join()
        .map_err(|_| AotError::Compile("compiler error reader stopped".into()))??;
    if bytes.len() > limit {
        return Err(AotError::Limit);
    }
    if !status.success() {
        return Err(AotError::Compile(String::from_utf8_lossy(&errors).into()));
    }
    Ok(bytes)
}

#[cfg(test)]
mod identity_tests {
    use super::{identity, identity_within, run, AotError};
    use crate::worker_process::wasm::aot_error_code;
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    struct Worker(PathBuf);
    impl Worker {
        fn new(name: &str, contents: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "chariox-identity-{name}-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::write(&path, contents).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }
        fn refusal(&self) -> AotError {
            identity::<serde_json::Value>(&self.0, &["identity"])
                .err()
                .expect("a broken worker has no identity")
        }
    }
    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// Row 2978: none of these is the App's fault, so none may ask for another App.
    #[test]
    fn a_worker_that_does_not_run_is_a_broken_installation() {
        for (name, contents) in [
            ("ends", &b"#!/bin/sh\necho broken >&2\nexit 1\n"[..]),
            ("silent", b"#!/bin/sh\nexit 0\n"),
            ("garbage", b"#!/bin/sh\necho hello\n"),
            ("cut-short", b"\x7fELF"),
            ("no-interpreter", b"#!/nowhere/sh\n"),
        ] {
            let error = Worker::new(name, contents).refusal();
            assert!(
                matches!(error, AotError::BrokenRuntime(_)),
                "{name}: {error:?}"
            );
            assert_eq!(aot_error_code(&error), "app_wasm_runtime", "{name}");
        }
        let gone = Worker(std::env::temp_dir().join("chariox-identity-never-installed"));
        assert_eq!(aot_error_code(&gone.refusal()), "app_wasm_runtime");
    }

    /// Row 2978: a machine without time or memory for the answer does not need a new Chariox.
    #[test]
    fn a_worker_that_is_not_given_the_time_is_no_broken_installation() {
        let asked = std::time::Instant::now();
        let slow = Worker::new("slow", b"#!/bin/sh\nexec sleep 60\n");
        let killed = Worker::new("killed", b"#!/bin/sh\nkill -9 $$\n");
        for (name, error) in [
            (
                "slow",
                identity_within::<serde_json::Value>(
                    &slow.0,
                    &["identity"],
                    std::time::Duration::from_millis(300),
                )
                .err()
                .unwrap(),
            ),
            ("killed", killed.refusal()),
        ] {
            assert!(
                matches!(error, AotError::Interrupted(_)),
                "{name}: {error:?}"
            );
            assert_eq!(aot_error_code(&error), "app_aot_busy", "{name}");
        }
        assert!(asked.elapsed() < std::time::Duration::from_secs(20));
        // A worker that crashes ends by a signal too, but by its own fault.
        let crashed = Worker::new("crashed", b"#!/bin/sh\nkill -SEGV $$\n");
        assert_eq!(aot_error_code(&crashed.refusal()), "app_wasm_runtime");
    }

    #[test]
    fn a_failed_compilation_stays_a_fault_of_the_component() {
        let worker = Worker::new("compiler", b"#!/bin/sh\necho bad component >&2\nexit 1\n");
        let error = run(&worker.0, &["precompile-stdio"], &[], 1024)
            .err()
            .unwrap();
        assert_eq!(aot_error_code(&error), "app_aot_compile");
        assert!(error.to_string().contains("bad component"));
    }
}
