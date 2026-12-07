//! MP-09 / MP-11 A03: verify an isolated owned session before pinned signals.
use crate::runtime::bounded_process::BoundedChildExt as _;
use std::io;

/// The session leader a kernel reaps: its own child, or the one the previous
/// program started and handed over across a hot reload (the exec keeps the
/// PID, so it is still this process's child, but `Child` cannot be rebuilt).
pub(super) enum Leader {
    Spawned(std::process::Child),
    Adopted(u32),
}

impl Leader {
    pub(super) fn id(&self) -> u32 {
        match self {
            Self::Spawned(child) => child.id(),
            Self::Adopted(pid) => *pid,
        }
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        use std::os::unix::process::ExitStatusExt as _;
        match self {
            Self::Spawned(child) => child.try_wait(),
            Self::Adopted(pid) => {
                let mut status = 0;
                // SAFETY: waitpid writes one c_int through a valid pointer.
                match unsafe { libc::waitpid(*pid as libc::pid_t, &mut status, libc::WNOHANG) } {
                    0 => Ok(None),
                    -1 => Err(io::Error::last_os_error()),
                    _ => Ok(Some(std::process::ExitStatus::from_raw(status))),
                }
            }
        }
    }

    /// Tests end their own children, which are never adopted ones.
    #[cfg(test)]
    pub(super) fn kill(&mut self) -> io::Result<()> {
        match self {
            Self::Spawned(child) => child.kill(),
            Self::Adopted(_) => Err(io::Error::other("an adopted child is not killed by handle")),
        }
    }

    #[cfg(test)]
    pub(super) fn stdout(&mut self) -> Option<std::process::ChildStdout> {
        match self {
            Self::Spawned(child) => child.stdout.take(),
            Self::Adopted(_) => None,
        }
    }

    #[cfg(test)]
    pub(super) fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        match self {
            Self::Spawned(child) => child.wait(),
            Self::Adopted(_) => self.bounded_wait(),
        }
    }

    pub(super) fn bounded_wait(&mut self) -> io::Result<std::process::ExitStatus> {
        match self {
            Self::Spawned(child) => child.bounded_wait(),
            Self::Adopted(_) => {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    if let Some(status) = self.try_wait()? {
                        return Ok(status);
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "adopted child did not exit before its reap deadline",
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
struct Member {
    pid: u32,
    group: u32,
    parent: u32,
    session: u32,
    start: u64,
    exited: bool,
}

/// A process's identity from its stat line. Its name is any bytes the process
/// chose (not always UTF-8): only the ASCII fields after its last ')' are
/// decoded.
#[cfg(target_os = "linux")]
fn member(pid: u32) -> io::Result<Member> {
    let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
    let invalid = || io::Error::other("invalid process identity");
    let end = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(invalid)?;
    let fields: Vec<_> = std::str::from_utf8(&stat[end + 1..])
        .map_err(|_| invalid())?
        .split_whitespace()
        .collect();
    let number = |index: usize| {
        fields
            .get(index)
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| io::Error::other("invalid process identity"))
    };
    Ok(Member {
        pid,
        group: u32::try_from(number(2)?).map_err(io::Error::other)?,
        parent: u32::try_from(number(1)?).map_err(io::Error::other)?,
        session: u32::try_from(number(3)?).map_err(io::Error::other)?,
        start: number(19)?,
        exited: matches!(fields.first().copied(), Some("Z" | "X")),
    })
}

/// A process that exits between listing and reading /proc is simply gone.
#[cfg(target_os = "linux")]
fn vanished(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

#[cfg(target_os = "linux")]
fn process_ids() -> io::Result<impl Iterator<Item = u32>> {
    Ok(std::fs::read_dir("/proc")?.filter_map(|entry| {
        entry
            .ok()?
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
    }))
}

#[cfg(target_os = "linux")]
fn leader(pid: u32, birth: u64) -> io::Result<Member> {
    let leader = member(pid)?;
    if leader.group != pid || leader.session != pid || birth == 0 || leader.start != birth {
        return Err(io::Error::other("process has no isolated owned session"));
    }
    Ok(leader)
}

#[cfg(target_os = "linux")]
fn members(pid: u32, birth: u64) -> io::Result<Vec<Member>> {
    let leader = leader(pid, birth)?;
    let mut members = Vec::new();
    for id in process_ids()? {
        let current = match member(id) {
            Ok(current) => current,
            Err(e) if vanished(&e) => continue,
            Err(e) => return Err(e),
        };
        if current.session != pid {
            if current.group == pid {
                return Err(io::Error::other("process group contains an unowned member"));
            }
            continue;
        }
        // A child may change groups without leaving this owned session.
        // The unreaped leader pins the session identity under its Child mutex.
        if current.start < leader.start {
            return Err(io::Error::other("process group contains an unowned member"));
        }
        members.push(current);
    }
    if !members.iter().any(|m| m.pid == pid) {
        return Err(io::Error::other("owned leader disappeared"));
    }
    Ok(members)
}

#[cfg(target_os = "linux")]
fn pin_member(current: &Member) -> io::Result<Option<std::os::fd::OwnedFd>> {
    use std::os::fd::FromRawFd;
    let pid = libc::pid_t::try_from(current.pid).map_err(io::Error::other)?;
    if pid <= 1 {
        return Err(io::Error::other("reserved process target"));
    }
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if raw < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw as libc::c_int) };
    let verified = match member(current.pid) {
        Ok(verified) => verified,
        Err(error) if vanished(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    if verified.start != current.start || verified.session != current.session {
        return Err(io::Error::other("owned process identity changed"));
    }
    Ok(Some(fd))
}

/// Caller holds the unreaped Child; only verified session members are pinned.
pub(super) fn signal_session(pid: u32, birth: u64, signal: libc::c_int) -> bool {
    if libc::pid_t::try_from(pid).is_err() || pid <= 1 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let Ok(owned) = members(pid, birth) else {
            return false;
        };
        // Pin and revalidate every executing member before signaling any.
        let mut pins = Vec::new();
        for current in owned.iter().filter(|member| !member.exited) {
            match pin_member(current) {
                Ok(Some(fd)) => pins.push(fd),
                Ok(None) => {}
                Err(_) => return false,
            }
        }
        let mut complete = true;
        for fd in pins {
            if unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    fd.as_raw_fd(),
                    signal,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            } < 0
                && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
            {
                complete = false;
            }
        }
        complete
    }
    #[cfg(target_os = "macos")]
    {
        // The unreaped leader keeps its PID, and so its group ID, this
        // group's. A member that left the group (setsid, setpgid) is not
        // reached: the stated macOS limit (`runtime::containment`).
        if leader(pid, birth).is_err() {
            return false;
        }
        // SAFETY: pid > 1, so the negative PID names exactly the leader's group.
        let sent = unsafe { libc::kill(-(pid as libc::pid_t), signal) } == 0;
        sent || io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (birth, signal);
        false
    }
}

/// The leader of the isolated group `pid` started at `birth`: it leads its
/// group (setsid at spawn, `Run::join`), is the process spawned, and is still
/// held unreaped. The run's own witness (`containment::held_leader`).
#[cfg(target_os = "macos")]
fn leader(pid: u32, birth: u64) -> io::Result<crate::runtime::containment::Process> {
    crate::runtime::containment::held_leader(pid, birth)
}

/// Keep the leader unreaped until every member of its group settles.
#[cfg(target_os = "macos")]
pub(super) fn poll_exit(
    child: &mut Leader,
    birth: u64,
) -> io::Result<Option<std::process::ExitStatus>> {
    if !leader(child.id(), birth)?.exited {
        return Ok(None);
    }
    // A member that could not be read is no confirmed exit.
    let mut running = false;
    for pid in crate::runtime::containment::group_members(child.id())?
        .into_iter()
        .filter(|pid| *pid != child.id())
    {
        running |= match crate::runtime::containment::process(pid) {
            Ok(member) => !member.exited,
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => false,
            Err(error) => return Err(error),
        };
    }
    if running {
        if !signal_session(child.id(), birth, libc::SIGKILL) {
            return Err(io::Error::other("owned descendants could not be settled"));
        }
        return Ok(None);
    }
    child.bounded_wait().map(Some)
}

/// Keep the leader unreaped until every executing session member settles.
#[cfg(target_os = "linux")]
pub(super) fn poll_exit(
    child: &mut Leader,
    birth: u64,
) -> io::Result<Option<std::process::ExitStatus>> {
    // Only the leader is read while it runs; the session scan starts at its exit.
    if !leader(child.id(), birth)?.exited {
        return Ok(None);
    }
    let group = members(child.id(), birth)?;
    if group.iter().any(|m| !m.exited) {
        if !signal_session(child.id(), birth, libc::SIGKILL) {
            return Err(io::Error::other("owned descendants could not be settled"));
        }
        return Ok(None);
    }
    child.bounded_wait().map(Some)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn poll_exit(
    _child: &mut Leader,
    _birth: u64,
) -> io::Result<Option<std::process::ExitStatus>> {
    Err(io::Error::other(
        "process ownership verification requires Linux",
    ))
}

#[cfg(target_os = "linux")]
pub(super) fn birth(pid: u32) -> io::Result<u64> {
    member(pid).map(|m| m.start)
}

/// Microseconds since the epoch.
#[cfg(target_os = "macos")]
pub(super) fn birth(pid: u32) -> io::Result<u64> {
    crate::runtime::containment::process(pid).map(|process| process.start)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn birth(_pid: u32) -> io::Result<u64> {
    Err(io::Error::other(
        "process ownership verification requires Linux",
    ))
}

/// Inherited by every watched process so descendants that outlive a crashed
/// kernel stay attributable to their wake after the session leader is gone.
pub(super) const WAKE_MARKER_ENV: &str = "CHARIOX_AGENT_WAKE_ID";

#[cfg(target_os = "linux")]
fn wake_marker(pid: u32) -> Option<String> {
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let prefix = format!("{WAKE_MARKER_ENV}=");
    environ.split(|b| *b == 0).find_map(|entry| {
        entry
            .strip_prefix(prefix.as_bytes())
            .and_then(|id| String::from_utf8(id.to_vec()).ok())
    })
}

/// Approximate a boot-relative process birth in the current realtime epoch.
/// Fail closed when either clock is unavailable. One tick covers quantization.
#[cfg(target_os = "linux")]
pub(super) fn start_time_ms(start: u64) -> Option<u64> {
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks <= 0 {
        return None;
    }
    let mut boot = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut boot) } != 0 || boot.tv_sec < 0 {
        return None;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let uptime = boot.tv_sec as u128 * 1000 + boot.tv_nsec as u128 / 1_000_000;
    u64::try_from(
        now.checked_sub(uptime)?
            .checked_add(start as u128 * 1000 / ticks as u128)?,
    )
    .ok()
}

/// A macOS birth is already in the realtime epoch.
#[cfg(target_os = "macos")]
pub(super) fn start_time_ms(start: u64) -> Option<u64> {
    Some(start / 1000)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn start_time_ms(_start: u64) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn born_after(current: &Member, launch_ms: u64) -> bool {
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks <= 0 {
        return false;
    }
    let tolerance = 1000u64.div_ceil(ticks as u64);
    start_time_ms(current.start).is_some_and(|birth| birth.saturating_add(tolerance) >= launch_ms)
}

/// Stops actual orphans still carrying a wake marker, born after its launch.
/// A live unrelated parent's descendants are ambiguous and never signalled.
/// Pin targets, confirm exit, then rescan for newly re-parented descendants.
#[cfg(target_os = "linux")]
pub(super) fn reap_orphans(
    wakes: &std::collections::BTreeMap<String, u64>,
) -> io::Result<std::collections::BTreeMap<String, usize>> {
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};
    let mut stopped = std::collections::BTreeMap::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut pins: Vec<(String, std::os::fd::OwnedFd)> = Vec::new();
    let mut empty_scans = 0;
    loop {
        let mut remaining = Vec::new();
        for (wake, fd) in pins.drain(..) {
            let mut pfd = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 0) };
            if ready < 0 {
                return Err(io::Error::last_os_error());
            }
            if ready > 0 && pfd.revents & libc::POLLIN != 0 {
                *stopped.entry(wake).or_insert(0) += 1;
            } else {
                remaining.push((wake, fd));
            }
        }
        pins = remaining;
        // Rescan only after every signalled parent has exited. Its children
        // are now re-parented, including descendants of a setsid child.
        if pins.is_empty() {
            for pid in process_ids()?.filter(|pid| *pid > 1 && *pid != std::process::id()) {
                let Some(wake) = wake_marker(pid).filter(|w| wakes.contains_key(w)) else {
                    continue;
                };
                let current = match member(pid) {
                    Ok(current) => current,
                    Err(error) if vanished(&error) => continue,
                    Err(error) => return Err(error),
                };
                if current.exited || current.parent != 1 || !born_after(&current, wakes[&wake]) {
                    continue;
                }
                let Some(fd) = pin_member(&current)? else {
                    continue;
                };
                if wake_marker(pid).as_ref() != Some(&wake)
                    || !member(pid).is_ok_and(|verified| {
                        verified.start == current.start
                            && verified.parent == 1
                            && born_after(&verified, wakes[&wake])
                    })
                {
                    return Err(io::Error::other(
                        "orphan identity changed; physical settlement unconfirmed",
                    ));
                }
                if unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        fd.as_raw_fd(),
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    )
                } < 0
                    && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
                {
                    return Err(io::Error::last_os_error());
                }
                pins.push((wake, fd));
            }
        }
        if pins.is_empty() {
            empty_scans += 1;
            if empty_scans == 2 {
                return Ok(stopped);
            }
        } else {
            empty_scans = 0;
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("escaped subtree exit unconfirmed at cleanup deadline; survivors may still be running"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// macOS reads no other process's environment, so a descendant that left
/// the group carries no wake this kernel can find: the stated limit.
#[cfg(target_os = "macos")]
pub(super) fn reap_orphans(
    _wakes: &std::collections::BTreeMap<String, u64>,
) -> io::Result<std::collections::BTreeMap<String, usize>> {
    Ok(std::collections::BTreeMap::new())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn reap_orphans(
    _wakes: &std::collections::BTreeMap<String, u64>,
) -> io::Result<std::collections::BTreeMap<String, usize>> {
    Err(io::Error::other("orphan settlement requires Linux"))
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn marked_count_for_test(wake: &str) -> usize {
    process_ids()
        .unwrap()
        .filter(|pid| {
            wake_marker(*pid).as_deref() == Some(wake) && member(*pid).is_ok_and(|m| !m.exited)
        })
        .count()
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::{birth, poll_exit, signal_session, Leader};
    use std::io::BufRead;
    use std::process::Stdio;

    fn running(pid: u32) -> bool {
        crate::runtime::containment::process(pid).is_ok_and(|found| !found.exited)
    }

    /// A watched process's group is signalled only with the birth recorded at
    /// spawn, and its leader is reaped only once no member of the group runs.
    #[test]
    fn a_watched_group_is_signalled_by_its_recorded_birth_and_reaped_after_its_members() {
        let run = crate::runtime::process_resources::Run::new("macos-watch").unwrap();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", "sleep 302 & echo $!; wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = crate::process_spawn::spawn_command(command, &run).unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let member: u32 = line.trim().parse().unwrap();
        let mut leader = Leader::Spawned(child);
        let born = birth(leader.id()).unwrap();
        assert!(born > 0);
        assert!(
            !signal_session(leader.id(), born + 1, libc::SIGKILL),
            "another birth never authorizes a signal"
        );
        assert!(running(leader.id()) && running(member));
        assert!(poll_exit(&mut leader, born).unwrap().is_none());
        assert!(signal_session(leader.id(), born, libc::SIGKILL));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let status = loop {
            if let Some(status) = poll_exit(&mut leader, born).unwrap() {
                break status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the signalled group must settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(libc::SIGKILL)
        );
        assert!(
            !running(member),
            "the leader was reaped while its group ran"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::{birth, poll_exit, signal_session, Leader};
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    fn named_not_utf8(pid: u32) -> bool {
        std::fs::read(format!("/proc/{pid}/comm"))
            .is_ok_and(|name| std::str::from_utf8(&name).is_err())
    }

    fn gone(pid: u32) -> bool {
        std::fs::read(format!("/proc/{pid}/stat")).map_or(true, |stat| {
            stat.iter()
                .rposition(|byte| *byte == b')')
                .is_some_and(|end| matches!(stat.get(end + 2), Some(b'Z' | b'X')))
        })
    }

    /// A process's name is bytes it chose, not always UTF-8: a watched
    /// session whose leader and member carry such names is still read,
    /// signalled and settled.
    #[test]
    fn a_watched_session_whose_names_are_not_utf8_is_signalled_and_settled() {
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"printf 'w\377' > /proc/$$/comm; sh -c 'printf "m\377" > /proc/$$/comm; sleep 302; :' & echo $!; wait"#,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // SAFETY: setsid only, between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let member: u32 = line.trim().parse().unwrap();
        let mut leader = Leader::Spawned(child);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !(named_not_utf8(leader.id()) && named_not_utf8(member)) {
            assert!(
                std::time::Instant::now() < deadline,
                "the processes did not take their names"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let born = birth(leader.id());
        let running = born
            .as_ref()
            .ok()
            .map(|born| poll_exit(&mut leader, *born).map(|status| status.is_none()));
        let signalled = born
            .as_ref()
            .is_ok_and(|born| signal_session(leader.id(), *born, libc::SIGKILL));
        let settled = born.as_ref().ok().and_then(|born| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Ok(Some(status)) = poll_exit(&mut leader, *born) {
                    break Some(status);
                }
                if std::time::Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        let member_gone = gone(member);
        if settled.is_none() {
            // SAFETY: this test's own session, by its leader's PID.
            unsafe { libc::kill(-(leader.id() as libc::pid_t), libc::SIGKILL) };
            let _ = leader.bounded_wait();
        }
        assert!(
            born.is_ok(),
            "a leader whose name is not UTF-8 has no readable birth"
        );
        assert!(
            matches!(running, Some(Ok(true))),
            "a running session whose names are not UTF-8 was not read as running"
        );
        assert!(
            signalled,
            "a session whose names are not UTF-8 was not signalled"
        );
        assert!(
            settled.is_some(),
            "a session whose names are not UTF-8 never settled"
        );
        assert!(member_gone, "the session's member outlived its settlement");
    }
}
