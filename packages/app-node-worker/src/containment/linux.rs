//! Linux seccomp + Landlock + rlimit containment applied in `pre_exec`
//! before `execve(node)`. Outbound sockets (`socket`, `connect`, `bind`,
//! `listen`, `accept`) and child process spawning (`fork`, `vfork`, non-thread
//! `clone`, `clone3`, `execveat`) are denied by seccomp; host filesystem access
//! is denied by Landlock.
use super::{apply_rlimits, landlock, prepare_rlimits, ContainmentPaths, Rlimits};
use std::{io, path::Path};

const ALLOW: u32 = 0x7fff0000;
const DENY: u32 = 0x00050000 | libc::EPERM as u32;
const KILL: u32 = 0x80000000;
#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc00000b7;
// asm-generic `__NR3264_fadvise64`, aarch64's only fadvise; the libc crate
// does not export it for aarch64 glibc.
#[cfg(target_arch = "aarch64")]
const SYS_FADVISE64: libc::c_long = 223;
#[cfg(target_arch = "x86_64")]
const SYS_FADVISE64: libc::c_long = libc::SYS_fadvise64;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
compile_error!("Node App worker containment supports Linux x86_64 and aarch64");

fn ins(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}
fn load(offset: u32) -> libc::sock_filter {
    ins(0x20, offset, 0, 0)
}
fn eq(k: u32, yes: u8, no: u8) -> libc::sock_filter {
    ins(0x15, k, yes, no)
}
fn ret(value: u32) -> libc::sock_filter {
    ins(0x06, value, 0, 0)
}
fn arg(index: u32) -> u32 {
    16 + index * 8
}
fn case(filter: &mut Vec<libc::sock_filter>, syscall: libc::c_long, body: &[libc::sock_filter]) {
    filter.push(eq(
        syscall as u32,
        0,
        body.len().try_into().expect("bounded seccomp block"),
    ));
    filter.extend_from_slice(body);
    filter.push(load(0));
}

pub(super) struct PreparedLinux {
    rlimits: Rlimits,
    landlock: landlock::PreparedLandlock,
    filter: Vec<libc::sock_filter>,
}

pub(super) fn prepare(paths: &ContainmentPaths) -> io::Result<PreparedLinux> {
    prepare_with_landlock(landlock::prepare(paths)?)
}

pub(super) fn prepare_probe(node_binary: &Path) -> io::Result<PreparedLinux> {
    prepare_with_landlock(landlock::prepare_probe(node_binary)?)
}

fn prepare_with_landlock(landlock: landlock::PreparedLandlock) -> io::Result<PreparedLinux> {
    let personality = unsafe { libc::personality(0xffffffff) };
    if personality < 0 || personality & libc::READ_IMPLIES_EXEC != 0 {
        return Err(io::Error::other(
            "APP_SANDBOX_PERSONALITY: implicit executable mappings refused",
        ));
    }
    let rlimits = prepare_rlimits()?;
    let filter = build_seccomp_filter();
    Ok(PreparedLinux {
        rlimits,
        landlock,
        filter,
    })
}

impl PreparedLinux {
    pub(super) unsafe fn apply_in_child(&self) -> io::Result<()> {
        if libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) != 0
            || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
        {
            return Err(io::Error::last_os_error());
        }
        apply_rlimits(&self.rlimits)?;
        self.landlock.apply_in_child()?;
        let program = libc::sock_fprog {
            len: self
                .filter
                .len()
                .try_into()
                .expect("bounded seccomp program"),
            filter: self.filter.as_ptr() as *mut libc::sock_filter,
        };
        if libc::syscall(libc::SYS_seccomp, 1, 1, &program) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn build_seccomp_filter() -> Vec<libc::sock_filter> {
    let mut filter = vec![load(4), eq(ARCH, 1, 0), ret(KILL), load(0)];

    // Force glibc pthread creation off clone3 onto filtered clone.
    case(
        &mut filter,
        libc::SYS_clone3,
        &[ret(0x00050000 | libc::ENOSYS as u32)],
    );

    // Allow only POSIX thread creation (CLONE_THREAD + shared VM/FS/FILES/SIGHAND);
    // block process forks (`child_process.spawn`, `fork`, `vfork`).
    let required = (libc::CLONE_VM
        | libc::CLONE_FS
        | libc::CLONE_FILES
        | libc::CLONE_SIGHAND
        | libc::CLONE_THREAD
        | libc::CLONE_SYSVSEM) as u32;
    let allowed = required
        | (libc::CLONE_SETTLS
            | libc::CLONE_PARENT_SETTID
            | libc::CLONE_CHILD_SETTID
            | libc::CLONE_CHILD_CLEARTID) as u32;
    case(
        &mut filter,
        libc::SYS_clone,
        &[
            load(arg(0) + 4),
            eq(0, 1, 0),
            ret(DENY),
            load(arg(0)),
            ins(0x54, !allowed, 0, 0),
            eq(0, 1, 0),
            ret(DENY),
            load(arg(0)),
            ins(0x54, required, 0, 0),
            eq(required, 1, 0),
            ret(DENY),
            ret(ALLOW),
        ],
    );

    // Read-only self prlimit64 (new_limit pointer == NULL).
    case(
        &mut filter,
        libc::SYS_prlimit64,
        &[
            load(arg(2)),
            eq(0, 1, 0),
            ret(DENY),
            load(arg(2) + 4),
            eq(0, 1, 0),
            ret(DENY),
            ret(ALLOW),
        ],
    );

    // Allow V8/libuv thread naming and VMA naming; block privilege/dumpable changes.
    const PR_SET_VMA: u32 = 0x53564d41;
    case(
        &mut filter,
        libc::SYS_prctl,
        &[
            load(arg(0) + 4),
            eq(0, 1, 0),
            ret(DENY),
            load(arg(0)),
            eq(libc::PR_SET_NAME as u32, 3, 0),
            eq(libc::PR_GET_NAME as u32, 2, 0),
            eq(PR_SET_VMA, 1, 0),
            ret(DENY),
            ret(ALLOW),
        ],
    );

    // Nonblocking / readable-bytes ioctls on inherited streams/pipes only.
    case(
        &mut filter,
        libc::SYS_ioctl,
        &[
            load(arg(1) + 4),
            eq(0, 1, 0),
            ret(DENY),
            load(arg(1)),
            eq(libc::FIONBIO as u32, 2, 0),
            eq(libc::FIONREAD as u32, 1, 0),
            ret(DENY),
            ret(ALLOW),
        ],
    );

    // In-process Unix socketpairs only; `socket`/`connect`/`bind`/`listen` stay denied.
    case(
        &mut filter,
        libc::SYS_socketpair,
        &[
            load(arg(0) + 4),
            eq(0, 1, 0),
            ret(DENY),
            load(arg(0)),
            eq(libc::AF_UNIX as u32, 1, 0),
            ret(DENY),
            load(arg(1) + 4),
            eq(0, 1, 0),
            ret(DENY),
            load(arg(1)),
            ins(
                0x54,
                !((libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK) as u32),
                0,
                0,
            ),
            eq(libc::SOCK_STREAM as u32, 1, 0),
            ret(DENY),
            load(arg(2)),
            eq(0, 1, 0),
            ret(DENY),
            ret(ALLOW),
        ],
    );

    // Allow execve strictly for the immediate `execve(node)` after pre_exec;
    // Landlock denies EXECUTE on every path except `node` and system libs,
    // and fork/vfork/clone(non-thread)/execveat are denied so no child can spawn.
    for syscall in [
        libc::SYS_execve,
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_readv,
        libc::SYS_writev,
        libc::SYS_pread64,
        libc::SYS_pwrite64,
        libc::SYS_close,
        libc::SYS_fcntl,
        libc::SYS_dup,
        libc::SYS_dup3,
        libc::SYS_lseek,
        libc::SYS_fstat,
        libc::SYS_fsync,
        libc::SYS_fdatasync,
        libc::SYS_ftruncate,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_brk,
        libc::SYS_pkey_alloc,
        libc::SYS_pkey_free,
        libc::SYS_pkey_mprotect,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack,
        libc::SYS_rt_sigtimedwait,
        libc::SYS_tgkill,
        libc::SYS_getpid,
        libc::SYS_getppid,
        libc::SYS_gettid,
        libc::SYS_getuid,
        libc::SYS_geteuid,
        libc::SYS_getgid,
        libc::SYS_getegid,
        libc::SYS_getrandom,
        libc::SYS_clock_gettime,
        libc::SYS_clock_getres,
        libc::SYS_gettimeofday,
        libc::SYS_nanosleep,
        libc::SYS_clock_nanosleep,
        libc::SYS_futex,
        libc::SYS_set_tid_address,
        libc::SYS_set_robust_list,
        libc::SYS_rseq,
        libc::SYS_sched_yield,
        libc::SYS_sched_getaffinity,
        libc::SYS_getrusage,
        libc::SYS_getrlimit,
        libc::SYS_eventfd2,
        libc::SYS_epoll_create1,
        libc::SYS_epoll_ctl,
        libc::SYS_epoll_pwait,
        libc::SYS_ppoll,
        libc::SYS_pselect6,
        libc::SYS_pipe2,
        libc::SYS_timerfd_create,
        libc::SYS_timerfd_settime,
        libc::SYS_timerfd_gettime,
        libc::SYS_recvfrom,
        libc::SYS_sendto,
        libc::SYS_recvmsg,
        libc::SYS_sendmsg,
        libc::SYS_getsockopt,
        libc::SYS_setsockopt,
        libc::SYS_getsockname,
        libc::SYS_getpeername,
        libc::SYS_shutdown,
        libc::SYS_uname,
        libc::SYS_sysinfo,
        libc::SYS_getcwd,
        libc::SYS_chdir,
        libc::SYS_membarrier,
        libc::SYS_exit,
        libc::SYS_exit_group,
        // Landlock-confined path syscalls (release_root RO, data/tmp RW only).
        libc::SYS_openat,
        libc::SYS_openat2,
        libc::SYS_newfstatat,
        libc::SYS_statx,
        libc::SYS_faccessat,
        libc::SYS_faccessat2,
        libc::SYS_getdents64,
        libc::SYS_readlinkat,
        libc::SYS_mkdirat,
        libc::SYS_unlinkat,
        libc::SYS_renameat2,
        libc::SYS_symlinkat,
        libc::SYS_linkat,
        libc::SYS_fstatfs,
        libc::SYS_statfs,
        libc::SYS_fallocate,
        libc::SYS_flock,
        SYS_FADVISE64,
    ] {
        case(&mut filter, syscall, &[ret(ALLOW)]);
    }

    #[cfg(target_arch = "x86_64")]
    for syscall in [
        libc::SYS_arch_prctl,
        libc::SYS_epoll_wait,
        libc::SYS_poll,
        libc::SYS_select,
        libc::SYS_dup2,
        libc::SYS_open,
        libc::SYS_stat,
        libc::SYS_lstat,
        libc::SYS_access,
        libc::SYS_readlink,
        libc::SYS_mkdir,
        libc::SYS_rmdir,
        libc::SYS_unlink,
        libc::SYS_rename,
        libc::SYS_renameat,
        libc::SYS_symlink,
        libc::SYS_link,
        libc::SYS_pipe,
        libc::SYS_eventfd,
    ] {
        case(&mut filter, syscall, &[ret(ALLOW)]);
    }

    filter.push(ret(DENY));
    filter
}
