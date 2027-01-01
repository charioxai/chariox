//! Linux Landlock filesystem confinement for the contained Node.js worker.
//! Grants read+exec ONLY to the pinned Node binary and system shared libraries,
//! read-only to the App release payload and harness script, and read+write
//! (without execute/device/socket/fifo) ONLY to the App's private data/tmp.
use super::ContainmentPaths;
use std::{
    ffi::CString,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

const EXECUTE: u64 = 1 << 0;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const MAKE_CHAR: u64 = 1 << 6;
const MAKE_SOCK: u64 = 1 << 9;
const MAKE_FIFO: u64 = 1 << 10;
const MAKE_BLOCK: u64 = 1 << 11;
const ABI1: u64 = (1 << 13) - 1;
const REFER: u64 = 1 << 13;
const TRUNCATE: u64 = 1 << 14;
const IOCTL_DEV: u64 = 1 << 15;
const RULE_PATH_BENEATH: libc::c_int = 1;
const CREATE_RULESET_VERSION: libc::c_uint = 1;

#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
}

#[repr(C, packed)]
struct PathBeneath {
    allowed_access: u64,
    parent_fd: i32,
}

pub(super) struct PreparedLandlock {
    ruleset: OwnedFd,
}

impl PreparedLandlock {
    pub(super) unsafe fn apply_in_child(&self) -> io::Result<()> {
        if libc::syscall(
            libc::SYS_landlock_restrict_self,
            self.ruleset.as_raw_fd(),
            0u32,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn unavailable(operation: &str) -> io::Error {
    let error = io::Error::last_os_error();
    io::Error::other(format!(
        "APP_SANDBOX_LANDLOCK: {operation}: {error}; Node worker requires Linux Landlock (5.13+)"
    ))
}

fn add_path(ruleset_fd: i32, path: &Path, allowed_access: u64, required: bool) -> io::Result<()> {
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::other("APP_SANDBOX_LANDLOCK: invalid path"))?;
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if !required && err.kind() == io::ErrorKind::NotFound {
            return Ok(());
        }
        return Err(io::Error::new(
            err.kind(),
            format!("APP_SANDBOX_LANDLOCK: open({}): {err}", path.display()),
        ));
    }
    let is_dir = unsafe {
        let mut st = std::mem::MaybeUninit::<libc::stat>::zeroed();
        if libc::fstat(fd, st.as_mut_ptr()) != 0 {
            let err = io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        (st.assume_init().st_mode & libc::S_IFMT) == libc::S_IFDIR
    };
    // Landlock rejects directory-only rights (e.g. READ_DIR) on regular files.
    let file_only_mask = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE;
    let effective_access = if is_dir {
        allowed_access
    } else {
        allowed_access & file_only_mask
    };
    let rule = PathBeneath {
        allowed_access: effective_access,
        parent_fd: fd,
    };
    let added = unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset_fd,
            RULE_PATH_BENEATH,
            &rule,
            0u32,
        )
    };
    unsafe {
        libc::close(fd);
    }
    if added != 0 {
        return Err(unavailable("landlock_add_rule"));
    }
    Ok(())
}

fn externalized_builtin_dirs(node_real: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(prefix) = node_real.parent().and_then(Path::parent) {
        dirs.push(prefix.join("share/nodejs"));
    }
    let system_dir = PathBuf::from("/usr/share/nodejs");
    if !dirs.contains(&system_dir) {
        dirs.push(system_dir);
    }
    dirs
}

pub(super) fn prepare(paths: &ContainmentPaths) -> io::Result<PreparedLandlock> {
    prepare_with_app(
        &paths.node_binary,
        Some((
            &paths.release_root,
            &paths.harness_file,
            &paths.writable_dirs,
        )),
    )
}

pub(super) fn prepare_probe(node_binary: &Path) -> io::Result<PreparedLandlock> {
    prepare_with_app(node_binary, None)
}

fn prepare_with_app(
    node_binary: &Path,
    app: Option<(&Path, &Path, &[PathBuf])>,
) -> io::Result<PreparedLandlock> {
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            CREATE_RULESET_VERSION,
        )
    };
    if abi < 1 {
        return Err(unavailable("landlock_create_ruleset(version)"));
    }
    let mut handled = ABI1;
    if abi >= 2 {
        handled |= REFER;
    }
    if abi >= 3 {
        handled |= TRUNCATE;
    }
    if abi >= 5 {
        handled |= IOCTL_DEV;
    }
    let attr = RulesetAttr {
        handled_access_fs: handled,
    };
    let raw_fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr,
            std::mem::size_of::<RulesetAttr>(),
            0u32,
        )
    } as libc::c_int;
    if raw_fd < 0 {
        return Err(unavailable("landlock_create_ruleset"));
    }
    if unsafe { libc::fcntl(raw_fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        let err = io::Error::last_os_error();
        unsafe {
            libc::close(raw_fd);
        }
        return Err(err);
    }
    let ruleset = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    let read_exec = (READ_FILE | READ_DIR | EXECUTE) & handled;
    let read_only = (READ_FILE | READ_DIR) & handled;
    let dev_null_rw = (READ_FILE | WRITE_FILE) & handled;
    let private_rw =
        handled & !(EXECUTE | MAKE_CHAR | MAKE_SOCK | MAKE_FIFO | MAKE_BLOCK | IOCTL_DEV);

    let node_real = std::fs::canonicalize(node_binary)?;
    add_path(ruleset.as_raw_fd(), &node_real, read_exec, true)?;
    if let Some(prefix_lib) = node_real
        .parent()
        .and_then(Path::parent)
        .map(|prefix| prefix.join("lib"))
    {
        if prefix_lib.is_dir() {
            add_path(ruleset.as_raw_fd(), &prefix_lib, read_exec, false)?;
        }
    }
    for system_lib in [
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/etc/ld.so.cache",
    ] {
        add_path(ruleset.as_raw_fd(), Path::new(system_lib), read_exec, false)?;
    }
    // Distro-packaged Node.js (e.g. Debian/Ubuntu libnode) externalizes builtin JS
    // modules (`cjs-module-lexer`, `undici`, `acorn`) and timezone data; grant read-only access.
    for system_ro in ["/usr/share/nodejs", "/usr/share/zoneinfo"] {
        add_path(ruleset.as_raw_fd(), Path::new(system_ro), read_only, false)?;
    }
    // Distro-packaged Node (e.g. Debian/Ubuntu `libnode`) externalizes
    // built-in JS modules (`cjs-module-lexer`, `undici`, `acorn`) here.
    for builtin_dir in externalized_builtin_dirs(&node_real) {
        if builtin_dir.is_dir() {
            add_path(ruleset.as_raw_fd(), &builtin_dir, read_only, false)?;
        }
    }

    // Minimal runtime device/CPU metadata reads needed by V8/libuv.
    add_path(
        ruleset.as_raw_fd(),
        Path::new("/dev/null"),
        dev_null_rw,
        true,
    )?;
    add_path(
        ruleset.as_raw_fd(),
        Path::new("/dev/urandom"),
        read_only,
        false,
    )?;
    add_path(
        ruleset.as_raw_fd(),
        Path::new("/dev/zero"),
        read_only,
        false,
    )?;
    add_path(
        ruleset.as_raw_fd(),
        Path::new("/sys/devices/system/cpu"),
        read_only,
        false,
    )?;

    if let Some((release_root, harness_file, writable_dirs)) = app {
        // Read-only App release payload and supervisor-owned harness file.
        let release_real = std::fs::canonicalize(release_root)?;
        let harness_real = std::fs::canonicalize(harness_file)?;
        add_path(ruleset.as_raw_fd(), &release_real, read_only, true)?;
        add_path(ruleset.as_raw_fd(), &harness_real, read_only, true)?;

        // Read/write private installation `data` and `tmp` directories only.
        for dir in writable_dirs {
            let dir_real: PathBuf = std::fs::canonicalize(dir)?;
            add_path(ruleset.as_raw_fd(), &dir_real, private_rw, true)?;
        }
    }

    Ok(PreparedLandlock { ruleset })
}

#[cfg(test)]
mod tests {
    use super::externalized_builtin_dirs;
    use std::path::{Path, PathBuf};

    #[test]
    fn externalized_builtin_dirs_include_prefix_and_system_nodejs_share() {
        assert_eq!(
            externalized_builtin_dirs(Path::new("/usr/bin/node")),
            vec![PathBuf::from("/usr/share/nodejs")]
        );
        assert_eq!(
            externalized_builtin_dirs(Path::new("/usr/local/bin/node")),
            vec![
                PathBuf::from("/usr/local/share/nodejs"),
                PathBuf::from("/usr/share/nodejs"),
            ]
        );
    }
}
