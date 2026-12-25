//! Who still holds the write end of a command's output pipe, found by the
//! pipe itself: a process that left the run's group, or one the pipe was
//! handed to, is no descendant the run's records can name.
use std::io;
#[cfg(unix)]
use std::os::fd::BorrowedFd;

use super::output_end::Writer;

/// What names a pipe, read once from its read end, so a search for its
/// writers holds no descriptor of it: its inode (Linux), or the handle its
/// write end carries (macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipeId(u64);

/// A search a test holds once it started, for the pipe it names: it sends on
/// the first channel when it starts and goes on when the second one ends.
#[cfg(any(test, feature = "test-support"))]
pub static HOLD: std::sync::Mutex<Option<Hold>> = std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
pub type Hold = (
    PipeId,
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

#[cfg(any(test, feature = "test-support"))]
fn held(pipe: PipeId) {
    let mut hold = HOLD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if hold.as_ref().is_some_and(|(held, _, _)| *held == pipe) {
        let (_, started, release) = hold.take().expect("checked above");
        drop(hold);
        let _ = started.send(());
        let _ = release.recv();
    }
}

#[cfg(target_os = "linux")]
pub fn identity(pipe: BorrowedFd<'_>) -> io::Result<PipeId> {
    use std::os::fd::AsRawFd;
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: fstat writes one stat through a valid pointer.
    if unsafe { libc::fstat(pipe.as_raw_fd(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(PipeId(stat.st_ino))
}

#[cfg(target_os = "macos")]
pub fn identity(pipe: BorrowedFd<'_>) -> io::Result<PipeId> {
    use std::os::fd::AsRawFd;
    Ok(PipeId(
        pipe_info(std::process::id(), pipe.as_raw_fd())?.pipe_peerhandle,
    ))
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub fn identity(_pipe: BorrowedFd<'_>) -> io::Result<PipeId> {
    Err(io::Error::other(
        "pipe holders are found on Linux and macOS",
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Default)]
struct Writers(Vec<Writer>);

/// The writers of the pipe `pipe` names; `run_group` is the group the run's
/// leader led. Processes this kernel may not inspect (another user's) are not
/// found.
#[cfg(target_os = "linux")]
pub fn writers(pipe: PipeId, run_group: Option<u32>) -> io::Result<Vec<Writer>> {
    #[cfg(any(test, feature = "test-support"))]
    held(pipe);
    // Both ends of a pipe link to the same name; only a writable one holds it open.
    let name = format!("pipe:[{}]", pipe.0);
    let mut found = Writers::default();
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|pid| pid.parse::<u32>().ok())
            .filter(|pid| *pid != std::process::id())
        else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        let writes = fds.flatten().any(|fd| {
            std::fs::read_link(fd.path()).is_ok_and(|link| link.as_os_str() == name.as_str())
                && writable(pid, &fd.file_name())
        });
        if writes {
            found.add(pid, group(pid), run_group);
        }
    }
    Ok(found.0)
}

#[cfg(target_os = "linux")]
fn writable(pid: u32, fd: &std::ffi::OsStr) -> bool {
    let Ok(info) = std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{}", fd.to_string_lossy()))
    else {
        return false;
    };
    info.lines()
        .find_map(|line| line.strip_prefix("flags:"))
        .and_then(|flags| i32::from_str_radix(flags.trim(), 8).ok())
        .is_some_and(|flags| flags & libc::O_ACCMODE != libc::O_RDONLY)
}

#[cfg(target_os = "linux")]
fn group(pid: u32) -> Option<u32> {
    let stat = crate::runtime::proc_file::text(format!("/proc/{pid}/stat")).ok()?;
    // After the command name: state, parent, group.
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()
}

/// macOS names a pipe end by a kernel handle and its other end by a peer
/// handle (`proc_pidfdinfo` PROC_PIDFDPIPEINFO): a writer's end has the
/// handle that this read end names as its peer.
#[cfg(target_os = "macos")]
pub fn writers(pipe: PipeId, run_group: Option<u32>) -> io::Result<Vec<Writer>> {
    #[cfg(any(test, feature = "test-support"))]
    held(pipe);
    let own = std::process::id();
    let peer = pipe.0;
    let mut found = Writers::default();
    for pid in crate::runtime::containment::all_processes()? {
        if pid == own {
            continue;
        }
        let Ok(fds) = open_files(pid) else {
            continue;
        };
        let writes = fds
            .iter()
            .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_PIPE as u32)
            .any(|fd| pipe_info(pid, fd.proc_fd).is_ok_and(|info| info.pipe_handle == peer));
        if writes {
            let group = crate::runtime::containment::process(pid)
                .ok()
                .map(|process| process.group);
            found.add(pid, group, run_group);
        }
    }
    Ok(found.0)
}

/// sys/proc_info.h; libc carries no pipe flavor.
#[cfg(target_os = "macos")]
#[repr(C)]
struct PipeFdInfo {
    file: [u8; 24],
    stat: libc::vinfo_stat,
    pipe_handle: u64,
    pipe_peerhandle: u64,
    pipe_status: libc::c_int,
    reserved: libc::c_int,
}

#[cfg(target_os = "macos")]
fn pipe_info(pid: u32, fd: libc::c_int) -> io::Result<PipeFdInfo> {
    const PROC_PIDFDPIPEINFO: libc::c_int = 6;
    let pid = libc::c_int::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: plain data; the kernel writes at most `size` bytes into it.
    let mut info: PipeFdInfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<PipeFdInfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDPIPEINFO,
            std::ptr::addr_of_mut!(info).cast(),
            size,
        )
    };
    if read != size {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

#[cfg(target_os = "macos")]
fn open_files(pid: u32) -> io::Result<Vec<libc::proc_fdinfo>> {
    let pid = libc::c_int::try_from(pid).map_err(io::Error::other)?;
    let entry = std::mem::size_of::<libc::proc_fdinfo>();
    let mut capacity = 64;
    loop {
        // SAFETY: plain data; the kernel writes at most `bytes` into it.
        let mut fds: Vec<libc::proc_fdinfo> = (0..capacity)
            .map(|_| unsafe { std::mem::zeroed() })
            .collect();
        let bytes = libc::c_int::try_from(capacity * entry).map_err(io::Error::other)?;
        let filled = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr().cast(),
                bytes,
            )
        };
        let Ok(filled) = usize::try_from(filled) else {
            return Err(io::Error::last_os_error());
        };
        if filled == 0 {
            return Err(io::Error::last_os_error());
        }
        let count = filled / entry;
        if count < capacity {
            fds.truncate(count);
            return Ok(fds);
        }
        capacity *= 2;
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn writers(_pipe: PipeId, _run_group: Option<u32>) -> io::Result<Vec<Writer>> {
    Err(io::Error::other(
        "pipe holders are found on Linux and macOS",
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Writers {
    fn add(&mut self, pid: u32, group: Option<u32>, run_group: Option<u32>) {
        self.0.push(Writer {
            pid,
            in_run_group: group.is_some() && group == run_group,
        });
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn row1979_the_group_of_a_writer_whose_name_is_no_text_is_known() {
        use std::os::unix::process::CommandExt;
        let odd = crate::runtime::proc_file::OddlyNamed::start(|command| {
            command.process_group(0);
        });
        assert_eq!(super::group(odd.pid()), Some(odd.pid()));
    }
}
