//! Who a process is, without having started it: its PID with the start time read when it was
//! first seen (a reused PID is another process), its parent, and, once it is a zombie, its exit
//! status. Linux reads `/proc`; macOS asks libproc.
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stat {
    pub parent: u32,
    pub session: u32,
    /// Linux: clock ticks since boot. macOS: microseconds since the epoch.
    pub start_ticks: u64,
    pub ended: bool,
    /// The raw wait status a zombie holds until its parent reaps it.
    pub status: Option<i32>,
}

#[cfg(target_os = "linux")]
pub(crate) fn stat(pid: u32) -> Option<Stat> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = text[text.rfind(')')? + 1..].split_whitespace().collect();
    let ended = matches!(fields.first().copied(), Some("Z" | "X"));
    Some(Stat {
        parent: fields.get(1)?.parse().ok()?,
        session: fields.get(3)?.parse().ok()?,
        start_ticks: fields.get(19)?.parse().ok()?,
        ended,
        // proc(5): field 52, `exit_code`, "in the form reported by waitpid".
        status: ended
            .then(|| fields.get(49).and_then(|code| code.parse().ok()))
            .flatten(),
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn stat(pid: u32) -> Option<Stat> {
    let process = crate::runtime::containment::process(pid).ok()?;
    // SAFETY: getsid reads one process's session; -1 is reported, never trusted.
    let session = unsafe { libc::getsid(pid as libc::pid_t) };
    Some(Stat {
        parent: process.parent,
        session: u32::try_from(session).unwrap_or(0),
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

/// Whether `pid`'s environment holds `name`, and `value` when one is given. Only Linux can read
/// another process's environment without its consent.
#[cfg(target_os = "linux")]
pub(crate) fn environment_has(pid: u32, name: &str, value: Option<&str>) -> bool {
    let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) else {
        return false;
    };
    let prefix = format!("{name}=");
    environ
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.strip_prefix(prefix.as_bytes()))
        .any(|found| value.is_none_or(|value| found == value.as_bytes()))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn environment_has(_pid: u32, _name: &str, _value: Option<&str>) -> bool {
    false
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
    #[cfg(not(target_os = "linux"))]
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

/// Signals `pid` and every process below it, each by its own identity. False when `pid` is no
/// longer the process that had `start_ticks`.
pub(crate) fn signal_tree(pid: u32, start_ticks: u64, sig: libc::c_int) -> bool {
    if !running(pid, start_ticks) {
        return false;
    }
    let parents = parents();
    for member in tree(pid, &parents) {
        let Some(identity) = stat(member) else {
            continue;
        };
        signal(member, identity.start_ticks, sig);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
