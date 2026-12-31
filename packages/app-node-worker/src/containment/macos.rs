//! macOS Seatbelt + rlimit containment applied in `pre_exec` before `execve(node)`.
use super::{apply_rlimits, macho, prepare_rlimits, seatbelt, ContainmentPaths, Rlimits};
use std::{
    ffi::{c_char, c_int},
    fs, io,
    path::{Path, PathBuf},
};

#[link(name = "sandbox")]
unsafe extern "C" {
    fn sandbox_init_with_parameters(
        profile: *const c_char,
        flags: u64,
        parameters: *const *const c_char,
        error: *mut *mut c_char,
    ) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
    fn sandbox_check(pid: libc::pid_t, operation: *const c_char, kind: c_int, ...) -> c_int;
}

pub(super) struct PreparedMacos {
    rlimits: Rlimits,
    profile: seatbelt::Profile,
    /// Pre-built null-terminated pointer array for async-signal-safe `pre_exec`.
    param_ptrs: Vec<*const c_char>,
}

// SAFETY: `param_ptrs` only holds immutable pointers into `self.profile.parameters`
// which is owned by `PreparedMacos` and never mutated after construction.
unsafe impl Send for PreparedMacos {}
unsafe impl Sync for PreparedMacos {}

pub(super) fn prepare(paths: &ContainmentPaths) -> io::Result<PreparedMacos> {
    let rlimits = prepare_rlimits()?;
    let node_bin = fs::canonicalize(&paths.node_binary)?;
    let release_root = fs::canonicalize(&paths.release_root)?;
    let harness_file = fs::canonicalize(&paths.harness_file)?;
    let writable_dirs = paths
        .writable_dirs
        .iter()
        .map(fs::canonicalize)
        .collect::<io::Result<Vec<PathBuf>>>()?;
    let extra_dylibs = macho::collect_non_system_dylibs(&node_bin)?;
    let profile = seatbelt::profile(
        &node_bin,
        &release_root,
        &harness_file,
        &writable_dirs,
        &extra_dylibs,
    )?;
    let param_ptrs: Vec<*const c_char> = profile
        .parameters
        .iter()
        .map(|s| s.as_ptr())
        .chain([std::ptr::null()])
        .collect();
    Ok(PreparedMacos {
        rlimits,
        profile,
        param_ptrs,
    })
}

pub(super) fn prepare_probe(node_binary: &Path) -> io::Result<PreparedMacos> {
    let rlimits = prepare_rlimits()?;
    let node_bin = fs::canonicalize(node_binary)?;
    let extra_dylibs = macho::collect_non_system_dylibs(&node_bin)?;
    let profile = seatbelt::probe_profile(&node_bin, &extra_dylibs)?;
    let param_ptrs: Vec<*const c_char> = profile
        .parameters
        .iter()
        .map(|s| s.as_ptr())
        .chain([std::ptr::null()])
        .collect();
    Ok(PreparedMacos {
        rlimits,
        profile,
        param_ptrs,
    })
}

impl PreparedMacos {
    pub(super) unsafe fn apply_in_child(&self) -> io::Result<()> {
        apply_rlimits(&self.rlimits)?;
        let mut error = std::ptr::null_mut();
        let rc = sandbox_init_with_parameters(
            self.profile.text.as_ptr(),
            0,
            self.param_ptrs.as_ptr(),
            &mut error,
        );
        let failure = (rc != 0).then(io::Error::last_os_error);
        if !error.is_null() {
            sandbox_free_error(error);
        }
        if let Some(err) = failure {
            return Err(err);
        }
        if sandbox_check(libc::getpid(), std::ptr::null(), 0) != 1 {
            return Err(io::Error::other(
                "APP_SANDBOX_PROFILE: Seatbelt installation failed",
            ));
        }
        Ok(())
    }
}
