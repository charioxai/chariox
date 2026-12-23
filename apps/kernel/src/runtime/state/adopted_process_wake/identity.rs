//! Who a process is, without having started it: its PID with the start time read when it was
//! first seen (a reused PID is another process), its parent, and, once it is a zombie, its exit
//! status. Linux reads `/proc`; macOS asks libproc.
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stat {
    pub parent: u32,
    pub group: u32,
    pub session: u32,
    /// Linux: clock ticks since boot. macOS: microseconds since the epoch.
    pub start_ticks: u64,
    pub ended: bool,
    /// The raw wait status a zombie holds until its parent reaps it.
    pub status: Option<i32>,
}

#[cfg(target_os = "linux")]
pub(crate) fn stat(pid: u32) -> Option<Stat> {
    let text = crate::runtime::proc_file::text(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = text[text.rfind(')')? + 1..].split_whitespace().collect();
    let ended = matches!(fields.first().copied(), Some("Z" | "X"));
    Some(Stat {
        parent: fields.get(1)?.parse().ok()?,
        group: fields.get(2)?.parse().ok()?,
        session: fields.get(3)?.parse().ok()?,
        start_ticks: fields.get(19)?.parse().ok()?,
        ended,
        // proc(5): field 52, `exit_code`, "in the form reported by waitpid".
        status: ended
            .then(|| fields.get(49).and_then(|code| code.parse().ok()))
            .flatten(),
    })
}

/// Resolves a macOS process's session ID: `PROC_FLAG_SLEADER` from `PROC_PIDTBSDINFO` identifies
/// cross-session leaders directly without hitting `getsid` `EPERM`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn resolve_macos_session(
    pid: u32,
    session_leader: bool,
    getsid_result: libc::pid_t,
) -> u32 {
    if session_leader {
        pid
    } else {
        u32::try_from(getsid_result).unwrap_or(0)
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn stat(pid: u32) -> Option<Stat> {
    let process = crate::runtime::containment::process(pid).ok()?;
    let session = if process.session_leader {
        resolve_macos_session(pid, true, -1)
    } else {
        // SAFETY: getsid reads one process's session; -1 (e.g. EPERM across sessions) is handled.
        let sid = unsafe { libc::getsid(pid as libc::pid_t) };
        resolve_macos_session(pid, false, sid)
    };
    Some(Stat {
        parent: process.parent,
        group: process.group,
        session,
        start_ticks: process.start,
        ended: process.exited,
        status: process.exit_status,
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn stat(_pid: u32) -> Option<Stat> {
    None
}

/// Whether `pid` is still the process that had `start_ticks`.
pub(crate) fn running(pid: u32, start_ticks: u64) -> bool {
    stat(pid).is_some_and(|s| s.start_ticks == start_ticks && !s.ended)
}

/// The exit code of `pid` if it is still the zombie of the process that had `start_ticks`:
/// a signal reads as 128 + its number, as a shell reports it.
pub(crate) fn exit_code(pid: u32, start_ticks: u64) -> Option<i32> {
    let stat = stat(pid).filter(|s| s.start_ticks == start_ticks && s.ended)?;
    stat.status.map(decode_status)
}

pub(crate) fn decode_status(status: i32) -> i32 {
    if status & 0x7f == 0 {
        (status >> 8) & 0xff
    } else {
        128 + (status & 0x7f)
    }
}

fn all_pids() -> Vec<u32> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_dir("/proc")
            .map(|listing| {
                listing
                    .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }
    #[cfg(target_os = "macos")]
    {
        crate::runtime::containment::all_processes().unwrap_or_default()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Vec::new()
    }
}

/// Every live process with its parent.
pub(crate) fn parents() -> HashMap<u32, u32> {
    all_pids()
        .into_iter()
        .filter_map(|pid| Some((pid, stat(pid).filter(|s| !s.ended)?.parent)))
        .collect()
}

/// The chain from `pid` up to (not including) the first of `roots`, or `None` when `pid` is not
/// below any of them.
pub(crate) fn chain_below(
    pid: u32,
    roots: &BTreeSet<u32>,
    parents: &HashMap<u32, u32>,
) -> Option<Vec<u32>> {
    let mut chain = vec![pid];
    let mut current = pid;
    for _ in 0..64 {
        let parent = *parents.get(&current)?;
        if roots.contains(&parent) {
            return Some(chain);
        }
        if parent <= 1 {
            return None;
        }
        chain.push(parent);
        current = parent;
    }
    None
}

/// `pid` and every live process below it, deepest first.
pub(crate) fn tree(pid: u32, parents: &HashMap<u32, u32>) -> Vec<u32> {
    let mut found = vec![pid];
    let mut next = 0;
    while next < found.len() && found.len() < 4096 {
        let parent = found[next];
        found.extend(
            parents
                .iter()
                .filter(|(child, p)| **p == parent && !found.contains(child))
                .map(|(child, _)| *child)
                .collect::<Vec<_>>(),
        );
        next += 1;
    }
    found.reverse();
    found
}

/// Parsed `KERN_PROCARGS2` buffer on macOS: argument vector and NUL-separated environment bytes.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcArgs {
    pub(crate) arguments: Vec<String>,
    pub(crate) environment: Vec<u8>,
}

/// Parses a macOS `KERN_PROCARGS2` buffer: native-endian `argc: i32`, NUL-terminated executable
/// path, NUL padding, `argc` NUL-terminated arguments, then NUL-terminated `NAME=value` entries.
/// Any truncated trailing environment entry (without a closing NUL) is dropped.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_procargs2(raw: &[u8]) -> Option<ProcArgs> {
    let (count_bytes, mut rest) = raw.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count_bytes)).ok()?;
    let path_end = rest.iter().position(|byte| *byte == 0)?;
    rest = &rest[path_end..];
    while let [0, tail @ ..] = rest {
        rest = tail;
    }
    let mut arguments = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let end = rest.iter().position(|byte| *byte == 0)?;
        arguments.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        rest = &rest[end + 1..];
    }
    while let [0, tail @ ..] = rest {
        rest = tail;
    }
    let mut environment = Vec::new();
    for entry in rest.split_inclusive(|byte| *byte == 0) {
        match entry {
            [0] => continue,
            [.., 0] => environment.extend_from_slice(entry),
            _ => break,
        }
    }
    Some(ProcArgs {
        arguments,
        environment,
    })
}

/// Clamps a `KERN_PROCARGS2` read buffer capacity to XNU's `ARG_MAX` ceiling so
/// `sysctl_procargsx` never rejects a request with `EINVAL` (`buflen > ARG_MAX`).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn clamp_procargs2_capacity(requested: usize, argmax: usize) -> usize {
    let min = std::mem::size_of::<libc::c_int>();
    let limit = argmax.max(min);
    requested.clamp(min, limit)
}

/// Chooses the initial `KERN_PROCARGS2` buffer size: uses a valid `oldp == NULL` size hint when
/// available, and falls back directly to `KERN_ARGMAX` when the hint query fails or is too small.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn initial_procargs2_capacity(hint: Option<usize>, argmax: usize) -> usize {
    match hint.filter(|size| *size >= std::mem::size_of::<libc::c_int>()) {
        Some(size) => {
            clamp_procargs2_capacity(size.saturating_add(size / 4).saturating_add(256), argmax)
        }
        None => clamp_procargs2_capacity(argmax, argmax),
    }
}

#[cfg(target_os = "macos")]
fn macos_argmax() -> usize {
    static ARGMAX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *ARGMAX.get_or_init(|| {
        let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
        let mut value: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>();
        // SAFETY: `value` is writable for `size` bytes.
        let status = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                std::ptr::addr_of_mut!(value).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if status == 0 && size == std::mem::size_of::<libc::c_int>() && value > 0 {
            value as usize
        } else {
            1024 * 1024
        }
    })
}

/// Reads `pid`'s arguments and environment via `KERN_PROCARGS2` on macOS (same-UID processes).
#[cfg(target_os = "macos")]
fn read_procargs2(pid: u32) -> Option<ProcArgs> {
    let pid = libc::c_int::try_from(pid).ok().filter(|pid| *pid > 1)?;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size = 0usize;
    // SAFETY: a null output pointer only queries the required buffer size.
    let sized = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    let argmax = macos_argmax();
    let mut capacity = initial_procargs2_capacity((sized == 0).then_some(size), argmax);
    for _ in 0..3 {
        let mut buffer = vec![0u8; capacity];
        let mut filled = buffer.len();
        // SAFETY: `buffer` is writable for `filled` bytes.
        let status = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buffer.as_mut_ptr().cast(),
                &mut filled,
                std::ptr::null_mut(),
                0,
            )
        };
        if status == 0 {
            buffer.truncate(filled);
            return parse_procargs2(&buffer);
        }
        if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOMEM) {
            let next = clamp_procargs2_capacity(capacity.saturating_mul(2), argmax);
            if next <= capacity {
                return None;
            }
            capacity = next;
            continue;
        }
        return None;
    }
    None
}

/// Returns the raw value of `name` in NUL-separated `NAME=value` environment bytes, if present.
pub(crate) fn environment_bytes_value<'a>(environ: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let prefix = format!("{name}=");
    environ
        .split(|byte| *byte == 0)
        .find_map(|entry| entry.strip_prefix(prefix.as_bytes()))
}

/// Whether NUL-separated `NAME=value` environment bytes hold `name`, and `value` when given.
pub(crate) fn environment_bytes_have(environ: &[u8], name: &str, value: Option<&str>) -> bool {
    let prefix = format!("{name}=");
    environ
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.strip_prefix(prefix.as_bytes()))
        .any(|found| value.is_none_or(|value| found == value.as_bytes()))
}

/// Raw NUL-separated `NAME=value` environment bytes of `pid`, when readable.
#[cfg(target_os = "linux")]
pub(crate) fn environment_bytes(pid: u32) -> Option<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/environ")).ok()
}

#[cfg(target_os = "macos")]
pub(crate) fn environment_bytes(pid: u32) -> Option<Vec<u8>> {
    read_procargs2(pid).map(|proc| proc.environment)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn environment_bytes(_pid: u32) -> Option<Vec<u8>> {
    None
}

/// Whether `pid`'s environment holds `name`, and `value` when one is given.
/// Linux reads `/proc/<pid>/environ`; macOS reads `KERN_PROCARGS2` for same-UID processes.
pub(crate) fn environment_has(pid: u32, name: &str, value: Option<&str>) -> bool {
    environment_bytes(pid).is_some_and(|environ| environment_bytes_have(&environ, name, value))
}

/// `pid`'s arguments, empty when they cannot be read.
pub(crate) fn arguments(pid: u32) -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .unwrap_or_default()
            .split(|byte| *byte == 0)
            .filter(|word| !word.is_empty())
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        read_procargs2(pid)
            .map(|proc| proc.arguments)
            .unwrap_or_default()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        Vec::new()
    }
}

/// Sends `signal` to `pid` if it is still the process that had `start_ticks`. On Linux the
/// identity is pinned with a pidfd first, so a PID reused in between is never signalled.
pub(crate) fn signal(pid: u32, start_ticks: u64, signal: libc::c_int) -> bool {
    if pid <= 1 || libc::pid_t::try_from(pid).is_err() || pid == std::process::id() {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        // SAFETY: pidfd_open takes a positive pid checked above and no flags.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
        if raw < 0 {
            return false;
        }
        // SAFETY: the kernel returned a new descriptor this function now owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw as libc::c_int) };
        if !running(pid, start_ticks) {
            return false;
        }
        // SAFETY: the pidfd names exactly the process verified above.
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            ) == 0
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: pid > 1 names one process, checked to be the same one just before.
        running(pid, start_ticks) && unsafe { libc::kill(pid as libc::pid_t, signal) } == 0
    }
}

/// A process by its PID and the start time it had when it was read.
pub(crate) type Identity = (u32, u64);

/// `pid` and every live process below it, deepest first, each with its identity; empty when `pid`
/// is no longer the process that had `start_ticks`.
pub(crate) fn tree_of(pid: u32, start_ticks: u64) -> Vec<Identity> {
    if !running(pid, start_ticks) {
        return Vec::new();
    }
    tree_of_with(pid, &parents())
}

/// Those of `members` that are still the processes they were, with every live process now below
/// one of them. A member whose parent ended was re-parented, and is still found by its identity.
pub(crate) fn still_of(members: &[Identity]) -> Vec<Identity> {
    let parents = parents();
    let mut found = BTreeSet::new();
    for &(pid, start_ticks) in members {
        if running(pid, start_ticks) {
            found.extend(tree_of_with(pid, &parents));
        }
    }
    found.into_iter().collect()
}

fn tree_of_with(pid: u32, parents: &HashMap<u32, u32>) -> Vec<Identity> {
    tree(pid, parents)
        .into_iter()
        .filter_map(|member| Some((member, stat(member).filter(|s| !s.ended)?.start_ticks)))
        .collect()
}

/// Signals `pid` and every process below it, each by its own identity. False when `pid` is no
/// longer the process that had `start_ticks`. Tests end the trees they start with it.
#[cfg(test)]
pub(crate) fn signal_tree(pid: u32, start_ticks: u64, sig: libc::c_int) -> bool {
    let members = tree_of(pid, start_ticks);
    for &(member, start_ticks) in &members {
        signal(member, start_ticks, sig);
    }
    !members.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn row1979_a_process_whose_name_is_no_text_is_running() {
        let odd = crate::runtime::proc_file::OddlyNamed::start(|_| {});
        let seen = stat(odd.pid()).unwrap();
        assert_eq!(seen.parent, std::process::id());
        assert!(running(odd.pid(), seen.start_ticks));
    }

    #[test]
    fn a_wait_status_reads_as_the_shell_reports_it() {
        assert_eq!(decode_status(3 << 8), 3);
        assert_eq!(decode_status(0), 0);
        assert_eq!(decode_status(libc::SIGKILL), 128 + libc::SIGKILL);
    }

    #[test]
    fn a_chain_ends_below_its_root_and_a_stranger_has_none() {
        let parents = HashMap::from([(10, 5), (11, 10), (12, 11), (20, 1)]);
        let roots = BTreeSet::from([5]);
        assert_eq!(chain_below(12, &roots, &parents), Some(vec![12, 11, 10]));
        assert_eq!(chain_below(20, &roots, &parents), None);
        assert_eq!(tree(10, &parents), vec![12, 11, 10]);
    }

    #[test]
    fn procargs2_parses_arguments_and_environment_for_macos_adoption() {
        let mut raw = 4_i32.to_ne_bytes().to_vec();
        raw.extend_from_slice(b"/bin/sh\0\0\0");
        for arg in ["sh", "-c", "", "/x/shell-snapshots/snapshot-bash-1.sh"] {
            raw.extend_from_slice(arg.as_bytes());
            raw.push(0);
        }
        for env in [
            "CHARIOX_PROVIDER_RUN_ID=run-868",
            "CHARIOX_PROVIDER_OWNER_INSTANCE=10:20:boot:host:home",
            "EMPTY=",
        ] {
            raw.extend_from_slice(env.as_bytes());
            raw.push(0);
        }
        // Truncated final entry without NUL must be dropped cleanly.
        raw.extend_from_slice(b"TRUNCATED=val");

        let parsed = parse_procargs2(&raw).expect("valid KERN_PROCARGS2 layout");
        assert_eq!(
            parsed.arguments,
            vec!["sh", "-c", "", "/x/shell-snapshots/snapshot-bash-1.sh"]
        );
        assert!(environment_bytes_have(
            &parsed.environment,
            "CHARIOX_PROVIDER_RUN_ID",
            Some("run-868")
        ));
        assert!(!environment_bytes_have(
            &parsed.environment,
            "CHARIOX_PROVIDER_RUN_ID",
            Some("other-run")
        ));
        assert!(environment_bytes_have(
            &parsed.environment,
            "CHARIOX_PROVIDER_OWNER_INSTANCE",
            Some("10:20:boot:host:home")
        ));
        assert!(environment_bytes_have(&parsed.environment, "EMPTY", None));
        assert!(!environment_bytes_have(
            &parsed.environment,
            "TRUNCATED",
            None
        ));
        assert!(!environment_bytes_have(
            &parsed.environment,
            "CHARIOX_AGENT_WAKE_ID",
            None
        ));

        // Malformed / truncated argument buffers return None.
        assert!(parse_procargs2(&[1, 0]).is_none());
        assert!(parse_procargs2(&(-1_i32).to_ne_bytes()).is_none());
        let mut short_args = 2_i32.to_ne_bytes().to_vec();
        short_args.extend_from_slice(b"/bin/sh\0sh\0");
        assert!(parse_procargs2(&short_args).is_none());

        // Large KERN_PROCARGS2 requests must clamp to ARG_MAX (XNU rejects buflen > ARG_MAX with EINVAL).
        let argmax = 1024 * 1024;
        assert_eq!(
            clamp_procargs2_capacity(900 * 1024 + 900 * 256 + 256, argmax),
            argmax
        );
        assert_eq!(clamp_procargs2_capacity(4 * 1024 * 1024, argmax), argmax);
        assert_eq!(clamp_procargs2_capacity(8192, argmax), 8192);
        assert_eq!(initial_procargs2_capacity(None, argmax), argmax);
        assert_eq!(initial_procargs2_capacity(Some(0), argmax), argmax);
        assert_eq!(
            initial_procargs2_capacity(Some(4096), argmax),
            4096 + 1024 + 256
        );
    }

    #[test]
    fn procargs2_skips_nul_padding_between_argv_and_envp_and_resolves_sleader() {
        let mut raw = 2_i32.to_ne_bytes().to_vec();
        raw.extend_from_slice(b"/bin/zsh\0\0\0\0");
        raw.extend_from_slice(b"-zsh\0-lc\0");
        // NUL padding between argv and envp (and between env entries) must not drop the environment.
        raw.extend_from_slice(b"\0\0\0CHARIOX_PROVIDER_RUN_ID=run-mac-868\0\0CHARIOX_PROVIDER_OWNER_INSTANCE=99:1:boot:host:h\0");

        let parsed = parse_procargs2(&raw).expect("padded KERN_PROCARGS2 layout");
        assert_eq!(parsed.arguments, vec!["-zsh", "-lc"]);
        assert_eq!(
            environment_bytes_value(&parsed.environment, "CHARIOX_PROVIDER_RUN_ID"),
            Some(b"run-mac-868".as_slice())
        );
        assert_eq!(
            environment_bytes_value(&parsed.environment, "CHARIOX_PROVIDER_OWNER_INSTANCE"),
            Some(b"99:1:boot:host:h".as_slice())
        );

        // PROC_FLAG_SLEADER identifies cross-session leaders even when getsid returns -1 (EPERM).
        assert_eq!(resolve_macos_session(69857, true, -1), 69857);
        assert_eq!(resolve_macos_session(69857, false, 69850), 69850);
        assert_eq!(resolve_macos_session(69857, false, -1), 0);
    }
}
