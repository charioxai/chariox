use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

#[cfg(target_os = "macos")]
use crate::folder_grants::FolderEntryKind;
use crate::folder_grants::{
    FolderAccessMode, FolderGrantError, FolderGrantStore, FolderQuotas, PinnedRootDir,
};

use super::{HarnessError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkspaceSyncOutcome {
    NotNeeded,
    Synced,
}

pub(super) struct MacosStagingState {
    staging_dir: PathBuf,
    initial_hashes: HashMap<String, [u8; 32]>,
    read_write: bool,
}

/// Verified, containment-ready workspace bound to either an App's private `app_data` dir
/// or an owner-approved `folder_grants` directory object.
pub(super) struct PreparedWorkspace {
    workspace_fd: OwnedFd,
    #[cfg(target_os = "macos")]
    canonical_path: PathBuf,
    access_mode: FolderAccessMode,
    /// Retains the verified pinned root descriptor for Linux inode binding and lifetime checks.
    _pinned_root: Option<PinnedRootDir>,
    macos_staging: Option<MacosStagingState>,
}

impl PreparedWorkspace {
    pub(super) fn workspace_fd(&self) -> RawFd {
        self.workspace_fd.as_raw_fd()
    }

    #[cfg(target_os = "macos")]
    pub(super) fn canonical_path(&self) -> &Path {
        &self.canonical_path
    }

    pub(super) fn access_mode(&self) -> FolderAccessMode {
        self.access_mode
    }

    /// Synchronizes changes from the macOS Seatbelt-confined private staging workspace
    /// back through the `folder_grants` broker's held-`dirfd` + verified-identity boundary.
    pub(super) fn sync_back_if_needed(
        &self,
        grants: &FolderGrantStore,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
    ) -> Result<WorkspaceSyncOutcome> {
        let Some(staging) = &self.macos_staging else {
            return Ok(WorkspaceSyncOutcome::NotNeeded);
        };
        if !staging.read_write {
            return Ok(WorkspaceSyncOutcome::NotNeeded);
        }
        sync_back_staging_via_broker(
            grants,
            owner_id,
            installation_id,
            grant_id,
            &staging.staging_dir,
            &staging.initial_hashes,
        )?;
        Ok(WorkspaceSyncOutcome::Synced)
    }

    /// Removes any temporary private staging workspace created for this run.
    pub(super) fn cleanup(&self) {
        if let Some(staging) = &self.macos_staging {
            let _ = fs::remove_dir_all(&staging.staging_dir);
        }
    }
}

/// Prepares a Mode A (`app_data`) private workspace.
pub(super) fn prepare_app_data_workspace(app_data_dir: &Path) -> Result<PreparedWorkspace> {
    if !app_data_dir.is_absolute() {
        return Err(HarnessError::InvalidRequest(
            "app_data_dir must be an absolute path".to_string(),
        ));
    }
    fs::create_dir_all(app_data_dir)?;
    let canonical = fs::canonicalize(app_data_dir)?;
    let fd = open_dir_nofollow(&canonical)?;
    Ok(PreparedWorkspace {
        workspace_fd: fd,
        #[cfg(target_os = "macos")]
        canonical_path: canonical,
        access_mode: FolderAccessMode::ReadWrite,
        _pinned_root: None,
        macos_staging: None,
    })
}

/// Prepares a Mode B (`approved_folders`) object-bound workspace:
/// - **Linux:** binds directly to the verified `PinnedRootDir` FD via Landlock inode pinning + `fchdir`.
/// - **macOS:** creates a private Seatbelt-confined staging workspace populated strictly from the
///   verified `PinnedRootDir` FD, synchronized back exclusively through `FolderGrantStore`.
pub(super) fn prepare_approved_folder_workspace(
    pinned: PinnedRootDir,
    staging_root: &Path,
    run_id: &str,
    quotas: FolderQuotas,
) -> Result<PreparedWorkspace> {
    let access_mode = pinned.record().access_mode;

    #[cfg(target_os = "macos")]
    {
        ensure_macos_seatbelt_available()?;
        fs::create_dir_all(staging_root)?;
        let staging_dir = staging_root.join(run_id);
        create_private_dir(&staging_dir)?;
        let canonical_staging = fs::canonicalize(&staging_dir)?;
        let mut initial_hashes = HashMap::new();
        if let Err(err) = populate_staging_from_pinned(
            &pinned,
            "",
            &canonical_staging,
            quotas,
            &mut initial_hashes,
        ) {
            let _ = fs::remove_dir_all(&canonical_staging);
            return Err(err);
        }
        let workspace_fd = open_dir_nofollow(&canonical_staging)?;
        Ok(PreparedWorkspace {
            workspace_fd,
            canonical_path: canonical_staging.clone(),
            access_mode,
            _pinned_root: Some(pinned),
            macos_staging: Some(MacosStagingState {
                staging_dir: canonical_staging,
                initial_hashes,
                read_write: access_mode == FolderAccessMode::ReadWrite,
            }),
        })
    }

    #[cfg(target_os = "linux")]
    {
        let _ = (staging_root, run_id, quotas);
        probe_linux_landlock_abi()?;
        let workspace_fd = dup_cloexec(pinned.as_raw_fd())?;
        Ok(PreparedWorkspace {
            workspace_fd,
            access_mode,
            _pinned_root: Some(pinned),
            macos_staging: None,
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (pinned, staging_root, run_id, quotas, access_mode);
        Err(HarnessError::InvalidRequest(
            "brokered harnesses require Linux or macOS".to_string(),
        ))
    }
}

#[cfg(target_os = "macos")]
fn create_private_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn populate_staging_from_pinned(
    pinned: &PinnedRootDir,
    rel_dir: &str,
    staging_root: &Path,
    quotas: FolderQuotas,
    initial_hashes: &mut HashMap<String, [u8; 32]>,
) -> Result<()> {
    let entries = pinned.list_dir(rel_dir, quotas.max_list_entries)?;
    for entry in entries {
        let rel_child = if rel_dir.is_empty() {
            entry.name.clone()
        } else {
            format!("{rel_dir}/{}", entry.name)
        };
        let target = staging_root.join(&rel_child);
        match entry.kind {
            FolderEntryKind::Directory => {
                create_private_dir(&target)?;
                populate_staging_from_pinned(
                    pinned,
                    &rel_child,
                    staging_root,
                    quotas,
                    initial_hashes,
                )?;
            }
            FolderEntryKind::File => {
                let bytes = pinned.read_file(&rel_child, quotas.max_file_bytes)?;
                let hash: [u8; 32] = Sha256::digest(&bytes).into();
                fs::write(&target, &bytes)?;
                initial_hashes.insert(rel_child, hash);
            }
        }
    }
    Ok(())
}

fn sync_back_staging_via_broker(
    grants: &FolderGrantStore,
    owner_id: &str,
    installation_id: &str,
    grant_id: &str,
    staging_root: &Path,
    initial_hashes: &HashMap<String, [u8; 32]>,
) -> Result<()> {
    let mut current_files = HashMap::<String, Vec<u8>>::new();
    collect_staging_files(staging_root, "", &mut current_files)?;

    let mut writes: Vec<&String> = current_files
        .iter()
        .filter_map(|(rel, bytes)| {
            let hash: [u8; 32] = Sha256::digest(bytes).into();
            (initial_hashes.get(rel) != Some(&hash)).then_some(rel)
        })
        .collect();
    writes.sort();

    let mut removed: Vec<&String> = initial_hashes
        .keys()
        .filter(|k| !current_files.contains_key(*k))
        .collect();
    removed.sort();

    // Preflight base-snapshot check across all candidate mutations so multi-file conflicts
    // are reported together before publishing anything. The broker also re-verifies each
    // file's base hash atomically inside the serialized publication boundary below.
    let mut conflicted_paths = Vec::new();
    for rel in &writes {
        let expected = initial_hashes.get(*rel).copied();
        match (
            expected,
            grants.read_file(owner_id, installation_id, grant_id, rel),
        ) {
            (None, Err(FolderGrantError::FileNotFound)) => {}
            (None, Ok(_)) => conflicted_paths.push((*rel).clone()),
            (Some(base), Ok(live_bytes)) => {
                let live_hash: [u8; 32] = Sha256::digest(&live_bytes).into();
                if live_hash != base {
                    conflicted_paths.push((*rel).clone());
                }
            }
            (Some(_), Err(FolderGrantError::FileNotFound)) => conflicted_paths.push((*rel).clone()),
            (_, Err(err)) => return Err(map_sync_error(err)),
        }
    }
    for rel in &removed {
        let base = initial_hashes[*rel];
        match grants.read_file(owner_id, installation_id, grant_id, rel) {
            Err(FolderGrantError::FileNotFound) => {}
            Ok(live_bytes) => {
                let live_hash: [u8; 32] = Sha256::digest(&live_bytes).into();
                if live_hash != base {
                    conflicted_paths.push((*rel).clone());
                }
            }
            Err(err) => return Err(map_sync_error(err)),
        }
    }
    if !conflicted_paths.is_empty() {
        conflicted_paths.sort();
        conflicted_paths.dedup();
        return Err(HarnessError::SyncBackConflict {
            conflicted_paths,
            preserved_staging_dir: staging_root.to_path_buf(),
            host_recovery_path: None,
            published: false,
        });
    }

    let mut published_any = false;

    // Publish created or modified files through the verified CAS broker boundary.
    for rel in writes {
        let bytes = &current_files[rel];
        let expected_base = initial_hashes.get(rel).copied();
        match grants.write_file_if_base_matches(
            owner_id,
            installation_id,
            grant_id,
            rel,
            bytes,
            expected_base,
        ) {
            Ok(()) => {
                published_any = true;
            }
            Err(FolderGrantError::Conflict { path, .. }) => {
                return Err(HarnessError::SyncBackConflict {
                    conflicted_paths: vec![path],
                    preserved_staging_dir: staging_root.to_path_buf(),
                    host_recovery_path: None,
                    published: published_any,
                });
            }
            Err(FolderGrantError::PublishedRecoveryPreserved {
                path,
                recovery_path,
                ..
            }) => {
                return Err(HarnessError::SyncBackConflict {
                    conflicted_paths: vec![path],
                    preserved_staging_dir: staging_root.to_path_buf(),
                    host_recovery_path: Some(recovery_path),
                    published: true,
                });
            }
            Err(err) => {
                if published_any || err.is_post_publish_uncertain() {
                    return Err(HarnessError::SyncBackPartialFailure {
                        failed_path: rel.clone(),
                        preserved_staging_dir: staging_root.to_path_buf(),
                        reason: err.to_string(),
                    });
                }
                return Err(map_sync_error(err));
            }
        }
    }

    // Remove files that existed in the initial snapshot and were deleted inside staging,
    // verifying at the CAS broker boundary that the host did not concurrently edit them.
    for rel in removed {
        let expected_base = initial_hashes[rel];
        match grants.remove_file_if_base_matches(
            owner_id,
            installation_id,
            grant_id,
            rel,
            expected_base,
        ) {
            Ok(()) => {
                published_any = true;
            }
            Err(FolderGrantError::FileNotFound) => {}
            Err(FolderGrantError::Conflict { path, .. }) => {
                return Err(HarnessError::SyncBackConflict {
                    conflicted_paths: vec![path],
                    preserved_staging_dir: staging_root.to_path_buf(),
                    host_recovery_path: None,
                    published: published_any,
                });
            }
            Err(FolderGrantError::PublishedRecoveryPreserved {
                path,
                recovery_path,
                ..
            }) => {
                return Err(HarnessError::SyncBackConflict {
                    conflicted_paths: vec![path],
                    preserved_staging_dir: staging_root.to_path_buf(),
                    host_recovery_path: Some(recovery_path),
                    published: true,
                });
            }
            Err(err) => {
                if published_any || err.is_post_publish_uncertain() {
                    return Err(HarnessError::SyncBackPartialFailure {
                        failed_path: rel.clone(),
                        preserved_staging_dir: staging_root.to_path_buf(),
                        reason: err.to_string(),
                    });
                }
                return Err(map_sync_error(err));
            }
        }
    }
    Ok(())
}

fn collect_staging_files(
    root: &Path,
    rel_dir: &str,
    out: &mut HashMap<String, Vec<u8>>,
) -> Result<()> {
    let dir_path = if rel_dir.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel_dir)
    };
    for entry in fs::read_dir(&dir_path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| HarnessError::InvalidRequest("non-UTF-8 staging filename".to_string()))?;
        let rel_child = if rel_dir.is_empty() {
            name
        } else {
            format!("{rel_dir}/{name}")
        };
        if file_type.is_symlink() {
            // Never publish symlinks created by a harness back into an approved folder.
            continue;
        }
        if file_type.is_dir() {
            collect_staging_files(root, &rel_child, out)?;
        } else if file_type.is_file() {
            let bytes = fs::read(entry.path())?;
            out.insert(rel_child, bytes);
        }
    }
    Ok(())
}

fn map_sync_error(err: FolderGrantError) -> HarnessError {
    match err {
        FolderGrantError::GrantNotFound => HarnessError::GrantNotFound,
        FolderGrantError::GrantRevoked => HarnessError::GrantRevoked,
        FolderGrantError::GrantIdentityMismatch => HarnessError::GrantIdentityMismatch,
        FolderGrantError::ReadOnlyGrant => HarnessError::ReadOnlyGrant,
        other => HarnessError::FolderGrant(other),
    }
}

fn open_dir_nofollow(path: &Path) -> Result<OwnedFd> {
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| HarnessError::InvalidRequest("path contains NUL".to_string()))?;
    let raw = unsafe {
        libc::open(
            cpath.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(HarnessError::Io(io::Error::last_os_error()));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

#[cfg(target_os = "linux")]
fn dup_cloexec(fd: RawFd) -> Result<OwnedFd> {
    let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if raw < 0 {
        return Err(HarnessError::Io(io::Error::last_os_error()));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

// ---------- macOS Seatbelt Containment ----------

#[cfg(target_os = "macos")]
pub(super) const SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";

#[cfg(target_os = "macos")]
pub(super) const MACOS_DOMAIN_MACH_PREFIX: &str = "com.chariox.harness-domain.";

#[cfg(target_os = "macos")]
pub(super) const MACOS_DOMAIN_MACH_DENY_PROBE: &str = "com.chariox.harness-domain.deny-probe";

#[cfg(target_os = "macos")]
pub(super) fn ensure_macos_seatbelt_available() -> Result<()> {
    let path = Path::new(SANDBOX_EXEC_PATH);
    let meta = fs::metadata(path).map_err(|err| {
        HarnessError::MacosContainmentUnavailable(format!("{SANDBOX_EXEC_PATH} unavailable: {err}"))
    })?;
    use std::os::unix::fs::PermissionsExt;
    if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
        return Err(HarnessError::MacosContainmentUnavailable(format!(
            "{SANDBOX_EXEC_PATH} is not executable"
        )));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn build_macos_seatbelt_profile(
    workspace: &PreparedWorkspace,
    program: &Path,
    domain_mach_marker: &str,
) -> Result<String> {
    ensure_macos_seatbelt_available()?;
    let canonical_ws = workspace.canonical_path();
    let canonical_prog = fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());

    let mut profile = String::from(
        "(version 1)\n\
         (deny default)\n\
         (allow process-exec)\n\
         (allow process-fork)\n\
         (allow signal (target self))\n\
         (allow process-info-pidinfo (target self))\n\
         (allow file-map-executable)\n\
         (allow sysctl-read)\n\
         (allow mach-lookup)\n\
         (allow file-read*\n\
           (literal \"/\")\n\
           (subpath \"/usr\")\n\
           (subpath \"/bin\")\n\
           (subpath \"/sbin\")\n\
           (subpath \"/System\")\n\
           (subpath \"/Library\")\n\
           (subpath \"/dev\")\n\
           (subpath \"/private/var/db\")\n\
           (subpath \"/private/var/select\")\n\
           (subpath \"/private/etc\"))\n\
         (allow file-write* (literal \"/dev/null\"))\n",
    );

    // Allow reading/executing the harness binary itself if it sits outside /usr or /bin.
    profile.push_str(&format!(
        "(allow file-read* (literal \"{}\"))\n",
        seatbelt_escape(&canonical_prog)
    ));

    // Allow ancestor directory metadata (NEVER file-read-data or file-write*) so getcwd() works.
    let mut anc = canonical_ws.parent();
    while let Some(dir) = anc {
        if dir != Path::new("/") {
            profile.push_str(&format!(
                "(allow file-read-metadata (literal \"{}\"))\n",
                seatbelt_escape(dir)
            ));
        }
        anc = dir.parent();
    }

    // Grant access ONLY to the confined workspace (never to the original granted host path!).
    let ws_escaped = seatbelt_escape(canonical_ws);
    profile.push_str(&format!("(allow file-read* (subpath \"{ws_escaped}\"))\n"));
    if workspace.access_mode() == FolderAccessMode::ReadWrite {
        profile.push_str(&format!("(allow file-write* (subpath \"{ws_escaped}\"))\n"));
    }

    // Kernel-enforced, unforgeable per-run Seatbelt domain marker inherited across fork(),
    // setsid(), double-fork, FD closure, chdir("/"), and env_clear()/execve(). Because
    // `(deny default)` denies `mach-register` for all other names, `sandbox_check` uniquely
    // and verifiably proves domain membership for every descendant of this run.
    profile.push_str(&format!(
        "(allow mach-register (global-name \"{domain_mach_marker}\"))\n"
    ));
    Ok(profile)
}

#[cfg(target_os = "macos")]
fn seatbelt_escape(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '\\' || ch == '"' {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

// ---------- Linux Landlock Inode-Bound Containment ----------

#[cfg(target_os = "linux")]
const LL_EXECUTE: u64 = 1 << 0;
#[cfg(target_os = "linux")]
const LL_WRITE_FILE: u64 = 1 << 1;
#[cfg(target_os = "linux")]
const LL_READ_FILE: u64 = 1 << 2;
#[cfg(target_os = "linux")]
const LL_READ_DIR: u64 = 1 << 3;
#[cfg(target_os = "linux")]
const LL_REMOVE_DIR: u64 = 1 << 4;
#[cfg(target_os = "linux")]
const LL_REMOVE_FILE: u64 = 1 << 5;
#[cfg(target_os = "linux")]
const LL_MAKE_REG: u64 = 1 << 7;
#[cfg(target_os = "linux")]
const LL_MAKE_DIR: u64 = 1 << 8;
#[cfg(target_os = "linux")]
const LL_ABI1: u64 = (1 << 13) - 1;
#[cfg(target_os = "linux")]
const LL_REFER: u64 = 1 << 13;
#[cfg(target_os = "linux")]
const LL_TRUNCATE: u64 = 1 << 14;
#[cfg(target_os = "linux")]
const LL_IOCTL_DEV: u64 = 1 << 15;
#[cfg(target_os = "linux")]
const LL_RULE_PATH_BENEATH: libc::c_int = 1;
#[cfg(target_os = "linux")]
const LL_CREATE_RULESET_VERSION: libc::c_uint = 1;

#[cfg(target_os = "linux")]
#[repr(C)]
struct LandlockRulesetAttr {
    handled_access_fs: u64,
}

#[cfg(target_os = "linux")]
#[repr(C, packed)]
struct LandlockPathBeneath {
    allowed_access: u64,
    parent_fd: i32,
}

#[cfg(target_os = "linux")]
pub(super) struct LinuxLandlockPlan {
    handled: u64,
    workspace_rights: u64,
    system_rules: Vec<(CString, u64)>,
}

#[cfg(target_os = "linux")]
pub(super) fn probe_linux_landlock_abi() -> Result<i64> {
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<LandlockRulesetAttr>(),
            0usize,
            LL_CREATE_RULESET_VERSION,
        )
    };
    if abi < 1 {
        return Err(HarnessError::LinuxContainmentUnavailable(format!(
            "Linux Landlock (kernel 5.13+) required: {}",
            io::Error::last_os_error()
        )));
    }
    Ok(abi as i64)
}

#[cfg(target_os = "linux")]
pub(super) fn build_linux_landlock_plan(
    workspace: &PreparedWorkspace,
    program: &Path,
) -> Result<LinuxLandlockPlan> {
    let abi = probe_linux_landlock_abi()?;
    let mut handled = LL_ABI1;
    if abi >= 2 {
        handled |= LL_REFER;
    }
    if abi >= 3 {
        handled |= LL_TRUNCATE;
    }
    if abi >= 5 {
        handled |= LL_IOCTL_DEV;
    }

    let workspace_rights = match workspace.access_mode() {
        FolderAccessMode::ReadOnly => (LL_READ_FILE | LL_READ_DIR) & handled,
        FolderAccessMode::ReadWrite => {
            (LL_READ_FILE
                | LL_READ_DIR
                | LL_WRITE_FILE
                | LL_REMOVE_DIR
                | LL_REMOVE_FILE
                | LL_MAKE_REG
                | LL_MAKE_DIR
                | LL_REFER
                | LL_TRUNCATE)
                & handled
        }
    };

    let sys_ro_exec = (LL_READ_FILE | LL_READ_DIR | LL_EXECUTE) & handled;
    let dev_null_rw = (LL_READ_FILE | LL_WRITE_FILE | LL_TRUNCATE) & handled;
    let mut system_rules = Vec::new();
    for dir in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc",
        "/proc/self",
    ] {
        if Path::new(dir).exists() {
            if let Ok(c) = CString::new(dir) {
                system_rules.push((c, sys_ro_exec));
            }
        }
    }
    for dev in ["/dev/null", "/dev/zero", "/dev/urandom"] {
        if Path::new(dev).exists() {
            if let Ok(c) = CString::new(dev) {
                system_rules.push((c, dev_null_rw));
            }
        }
    }
    let canonical_prog = fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    if let Ok(c) = CString::new(canonical_prog.as_os_str().as_bytes()) {
        system_rules.push((c, (LL_READ_FILE | LL_EXECUTE) & handled));
    }

    Ok(LinuxLandlockPlan {
        handled,
        workspace_rights,
        system_rules,
    })
}

/// Async-signal-safe Landlock application invoked inside `pre_exec` (zero heap allocations).
/// Binds the workspace rule directly to `workspace_fd` (kernel inode object), so renaming
/// and replacing the original directory path grants the harness ZERO access to any decoy.
#[cfg(target_os = "linux")]
pub(super) unsafe fn apply_linux_landlock_in_pre_exec(
    plan: &LinuxLandlockPlan,
    workspace_fd: RawFd,
) -> io::Result<()> {
    if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
        return Err(io::Error::last_os_error());
    }
    let attr = LandlockRulesetAttr {
        handled_access_fs: plan.handled,
    };
    let ruleset = libc::syscall(
        libc::SYS_landlock_create_ruleset,
        &attr,
        std::mem::size_of::<LandlockRulesetAttr>(),
        0u32,
    ) as libc::c_int;
    if ruleset < 0 {
        return Err(io::Error::last_os_error());
    }

    let add_fd = |fd: RawFd, rights: u64| -> io::Result<()> {
        let rule = LandlockPathBeneath {
            allowed_access: rights,
            parent_fd: fd,
        };
        if libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset,
            LL_RULE_PATH_BENEATH,
            &rule,
            0u32,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    };

    let apply_result = (|| -> io::Result<()> {
        // Attach Landlock rule directly to the verified workspace inode FD.
        add_fd(workspace_fd, plan.workspace_rights)?;
        for (cpath, rights) in &plan.system_rules {
            let fd = libc::open(cpath.as_ptr(), libc::O_PATH | libc::O_CLOEXEC);
            if fd < 0 {
                continue;
            }
            let res = add_fd(fd, *rights);
            libc::close(fd);
            res?;
        }
        if libc::syscall(libc::SYS_landlock_restrict_self, ruleset, 0u32) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();

    libc::close(ruleset);
    apply_result
}
