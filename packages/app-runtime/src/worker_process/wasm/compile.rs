//! Bounded offline compiler/identity subprocesses owned by the kernel.
use super::*;
use std::{
    process::Child,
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
pub(in crate::worker_process) enum SubprocessFailure {
    Spawn(std::io::Error),
    Exited(String),
    Signaled(Option<i32>),
    TimedOut,
    OutputLimit,
    Io(std::io::Error),
    PipeUnavailable,
    ReaderStopped(&'static str),
}

impl SubprocessFailure {
    pub(in crate::worker_process) fn into_aot_error(self) -> AotError {
        match self {
            Self::Spawn(err) | Self::Io(err) => AotError::Io(err),
            Self::Exited(stderr) => AotError::Compile(stderr),
            Self::Signaled(signal) => {
                AotError::Compile(format!("subprocess terminated by signal {signal:?}"))
            }
            Self::TimedOut => AotError::Compile(
                "offline compilation timed out; retry with the current runtime".into(),
            ),
            Self::OutputLimit => AotError::Limit,
            Self::PipeUnavailable => AotError::Incompatible,
            Self::ReaderStopped(message) => AotError::Compile(message.into()),
        }
    }
}

pub(in crate::worker_process) fn run(
    program: &Path,
    args: &[&str],
    input: &[u8],
    limit: usize,
) -> Result<Vec<u8>, AotError> {
    run_with_timeout(program, args, input, limit, Duration::from_secs(120))
}

pub(in crate::worker_process) fn run_with_timeout(
    program: &Path,
    args: &[&str],
    input: &[u8],
    limit: usize,
    timeout: Duration,
) -> Result<Vec<u8>, AotError> {
    run_with_timeout_raw(program, args, input, limit, timeout)
        .map_err(SubprocessFailure::into_aot_error)
}

pub(in crate::worker_process) fn run_with_timeout_raw(
    program: &Path,
    args: &[&str],
    input: &[u8],
    limit: usize,
    timeout: Duration,
) -> Result<Vec<u8>, SubprocessFailure> {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(SubprocessFailure::Spawn)?;
    let mut owned = OwnedChild(Some(child));
    let child = owned.0.as_mut().unwrap();
    let stdout = child
        .stdout
        .take()
        .ok_or(SubprocessFailure::PipeUnavailable)?;
    let stderr = child
        .stderr
        .take()
        .ok_or(SubprocessFailure::PipeUnavailable)?;
    let exceeded = Arc::new(AtomicBool::new(false));
    let overflow = exceeded.clone();
    let output = thread::Builder::new()
        .name("app-compiler-output".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(limit as u64 + 1).read_to_end(&mut bytes)?;
            overflow.store(bytes.len() > limit, Ordering::Release);
            Ok::<_, std::io::Error>(bytes)
        })
        .map_err(SubprocessFailure::Io)?;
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
        })
        .map_err(SubprocessFailure::Io)?;
    let stdin = child
        .stdin
        .take()
        .ok_or(SubprocessFailure::PipeUnavailable)?;
    let input = input.to_owned();
    let deadline = Instant::now() + timeout;
    let writer = thread::Builder::new()
        .name("app-compiler-input".into())
        .spawn(move || {
            let mut stdin = stdin;
            stdin.write_all(&input)
        })
        .map_err(SubprocessFailure::Io)?;
    let status = loop {
        if exceeded.load(Ordering::Acquire) {
            return Err(SubprocessFailure::OutputLimit);
        }
        if Instant::now() >= deadline {
            return Err(SubprocessFailure::TimedOut);
        }
        if let Some(status) = owned
            .0
            .as_mut()
            .unwrap()
            .try_wait()
            .map_err(SubprocessFailure::Io)?
        {
            // try_wait reaped this PID. The drop guard must never signal it.
            owned.0.take();
            break status;
        }
        thread::sleep(Duration::from_millis(20));
    };
    writer
        .join()
        .map_err(|_| SubprocessFailure::ReaderStopped("compiler input writer stopped"))?
        .map_err(SubprocessFailure::Io)?;
    let bytes = output
        .join()
        .map_err(|_| SubprocessFailure::ReaderStopped("compiler output reader stopped"))?
        .map_err(SubprocessFailure::Io)?;
    let errors = errors
        .join()
        .map_err(|_| SubprocessFailure::ReaderStopped("compiler error reader stopped"))?
        .map_err(SubprocessFailure::Io)?;
    if bytes.len() > limit {
        return Err(SubprocessFailure::OutputLimit);
    }
    if !status.success() {
        if status.code().is_some() {
            return Err(SubprocessFailure::Exited(
                String::from_utf8_lossy(&errors).into(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            return Err(SubprocessFailure::Signaled(status.signal()));
        }
        #[cfg(not(unix))]
        {
            return Err(SubprocessFailure::Exited(
                String::from_utf8_lossy(&errors).into(),
            ));
        }
    }
    Ok(bytes)
}
