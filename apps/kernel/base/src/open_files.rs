//! Raises the kernel process's soft `RLIMIT_NOFILE` up to its existing hard limit at startup.
//!
//! Linux service managers and container hosts commonly start processes with a 1024 soft limit
//! even when the hard limit is much larger (such as 524288), and macOS defaults to 256 with an
//! unlimited hard limit. Raising the soft limit within the existing hard limit lets a busy kernel
//! serve terminals, providers, and connections without introducing an arbitrary cap or overriding
//! a lower hard limit set by an operator or test harness.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFilesLimit {
    pub before: u64,
    pub after: u64,
    pub hard: u64,
    pub error: Option<String>,
}

/// Raises the process's soft open-file limit up to its existing hard limit (bounded by
/// OS per-process caps when the hard limit is `RLIM_INFINITY`). Never lowers the soft
/// limit and never raises the hard limit.
#[cfg(unix)]
pub fn configure() -> OpenFilesLimit {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `getrlimit` initializes our valid `rlimit` struct.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut current) } != 0 {
        let error = std::io::Error::last_os_error();
        return OpenFilesLimit {
            before: 0,
            after: 0,
            hard: 0,
            error: Some(format!("getrlimit(RLIMIT_NOFILE) failed: {error}")),
        };
    }
    let before = current.rlim_cur;
    let hard = current.rlim_max;
    let target = target_soft_limit(current.rlim_cur, current.rlim_max);
    if target <= current.rlim_cur {
        return OpenFilesLimit {
            before,
            after: before,
            hard,
            error: None,
        };
    }
    let raised = libc::rlimit {
        rlim_cur: target,
        rlim_max: current.rlim_max,
    };
    // SAFETY: `setrlimit` only raises `rlim_cur` within `current.rlim_max` during single-threaded startup.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) } != 0 {
        let error = std::io::Error::last_os_error();
        return OpenFilesLimit {
            before,
            after: before,
            hard,
            error: Some(format!(
                "setrlimit(RLIMIT_NOFILE, soft={target}, hard={hard}) failed: {error}"
            )),
        };
    }
    let mut verified = current;
    // SAFETY: read back the applied soft limit from the OS.
    let after = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut verified) } == 0 {
        verified.rlim_cur
    } else {
        target
    };
    OpenFilesLimit {
        before,
        after,
        hard,
        error: None,
    }
}

#[cfg(not(unix))]
pub fn configure() -> OpenFilesLimit {
    OpenFilesLimit {
        before: 0,
        after: 0,
        hard: 0,
        error: None,
    }
}

/// Matches Darwin `<sys/syslimits.h>` `OPEN_MAX`, used when `kern.maxfilesperproc` cannot be read.
#[cfg(any(target_os = "macos", all(any(test, feature = "test-support"), unix)))]
const MACOS_OPEN_MAX: libc::rlim_t = 10_240;

#[cfg(unix)]
const fn compute_target_soft_limit(
    soft: libc::rlim_t,
    hard: libc::rlim_t,
    infinity: libc::rlim_t,
    os_cap: Option<libc::rlim_t>,
) -> libc::rlim_t {
    let ceiling = if hard == infinity {
        match os_cap {
            Some(cap) => cap,
            None => soft,
        }
    } else {
        match os_cap {
            Some(cap) if cap < hard => cap,
            _ => hard,
        }
    };
    if ceiling > soft {
        ceiling
    } else {
        soft
    }
}

#[cfg(target_os = "linux")]
fn target_soft_limit(soft: libc::rlim_t, hard: libc::rlim_t) -> libc::rlim_t {
    let nr_open = std::fs::read_to_string("/proc/sys/fs/nr_open")
        .ok()
        .and_then(|text| text.trim().parse::<libc::rlim_t>().ok())
        .filter(|&value| value > 0);
    compute_target_soft_limit(soft, hard, libc::RLIM_INFINITY, nr_open)
}

#[cfg(target_os = "macos")]
fn target_soft_limit(soft: libc::rlim_t, hard: libc::rlim_t) -> libc::rlim_t {
    let max_per_proc = macos_maxfilesperproc().unwrap_or(MACOS_OPEN_MAX);
    compute_target_soft_limit(soft, hard, libc::RLIM_INFINITY, Some(max_per_proc))
}

#[cfg(target_os = "macos")]
fn macos_maxfilesperproc() -> Option<libc::rlim_t> {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: read-only integer sysctl lookup for `kern.maxfilesperproc`.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&mut value as *mut libc::c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && size == std::mem::size_of::<libc::c_int>() && value > 0)
        .then_some(value as libc::rlim_t)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn target_soft_limit(soft: libc::rlim_t, hard: libc::rlim_t) -> libc::rlim_t {
    compute_target_soft_limit(soft, hard, libc::RLIM_INFINITY, None)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    const MODE: &str = "CHARIOX_OPEN_FILES_TEST_MODE";
    const TEST: &str = "open_files::tests::configure_raises_soft_limit_to_hard_limit";

    fn run_in_child(mode: &str) -> String {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([TEST, "--exact", "--nocapture", "--test-threads=1"])
            .env(MODE, mode)
            .output()
            .expect("isolated open_files child should run");
        assert!(
            output.status.success(),
            "open_files child ({mode}) failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn compute_target_soft_limit_handles_linux_macos_and_infinity_caps() {
        const DARWIN_RLIM_INFINITY: libc::rlim_t = 0x7fff_ffff_ffff_ffff;

        // Linux: raises soft up to hard, bounded by nr_open.
        assert_eq!(
            compute_target_soft_limit(1024, 524_288, libc::RLIM_INFINITY, Some(1_048_576)),
            524_288
        );
        assert_eq!(
            compute_target_soft_limit(1024, 2_000_000, libc::RLIM_INFINITY, Some(1_048_576)),
            1_048_576
        );
        assert_eq!(
            compute_target_soft_limit(
                1024,
                libc::RLIM_INFINITY,
                libc::RLIM_INFINITY,
                Some(1_048_576)
            ),
            1_048_576
        );
        assert_eq!(
            compute_target_soft_limit(1024, libc::RLIM_INFINITY, libc::RLIM_INFINITY, None),
            1024
        );

        // macOS: uses kern.maxfilesperproc or MACOS_OPEN_MAX (10_240) fallback under RLIM_INFINITY,
        // and respects lower operator/test hard caps without ever lowering soft.
        assert_eq!(
            compute_target_soft_limit(
                256,
                DARWIN_RLIM_INFINITY,
                DARWIN_RLIM_INFINITY,
                Some(24_576)
            ),
            24_576
        );
        assert_eq!(
            compute_target_soft_limit(
                256,
                DARWIN_RLIM_INFINITY,
                DARWIN_RLIM_INFINITY,
                Some(MACOS_OPEN_MAX)
            ),
            10_240
        );
        assert_eq!(
            compute_target_soft_limit(256, 320, DARWIN_RLIM_INFINITY, Some(MACOS_OPEN_MAX)),
            320
        );
        assert_eq!(
            compute_target_soft_limit(
                20_000,
                DARWIN_RLIM_INFINITY,
                DARWIN_RLIM_INFINITY,
                Some(MACOS_OPEN_MAX)
            ),
            20_000
        );
        assert_eq!(
            compute_target_soft_limit(20_000, 10_000, libc::RLIM_INFINITY, None),
            20_000
        );

        // Other Unix: raises soft to finite hard limit, keeps soft when hard is infinite.
        assert_eq!(
            compute_target_soft_limit(1024, 8192, libc::RLIM_INFINITY, None),
            8192
        );
    }

    #[test]
    fn configure_raises_soft_limit_to_hard_limit() {
        // RLIMIT_NOFILE is process-wide; isolate mutations in a child process.
        match std::env::var(MODE).as_deref() {
            Ok("raise") => {
                let mut current = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                assert_eq!(
                    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut current) },
                    0
                );
                let target_hard = current.rlim_max.min(8192);
                let lowered_soft = target_hard.min(1024);
                let lowered = libc::rlimit {
                    rlim_cur: lowered_soft,
                    rlim_max: target_hard,
                };
                assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &lowered) }, 0);

                let outcome = configure();
                assert_eq!(outcome.error, None);
                assert_eq!(outcome.before, lowered_soft);
                assert_eq!(outcome.after, target_hard);
                assert_eq!(outcome.hard, target_hard);

                let mut verified = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                assert_eq!(
                    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut verified) },
                    0
                );
                assert_eq!(verified.rlim_cur, target_hard);
                assert_eq!(verified.rlim_max, target_hard);
            }
            Ok("respect_hard_cap") => {
                let mut current = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                assert_eq!(
                    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut current) },
                    0
                );
                let capped = current.rlim_max.min(320);
                let limit = libc::rlimit {
                    rlim_cur: capped,
                    rlim_max: capped,
                };
                assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);

                let outcome = configure();
                assert_eq!(outcome.error, None);
                assert_eq!(outcome.before, capped);
                assert_eq!(outcome.after, capped);
                assert_eq!(outcome.hard, capped);
            }
            _ => {
                run_in_child("raise");
                run_in_child("respect_hard_cap");
            }
        }
    }
}
