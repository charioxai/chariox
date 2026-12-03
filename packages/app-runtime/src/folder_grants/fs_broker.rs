use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::store::FolderGrantRecord;
use super::{FolderGrantError, Result};

/// Bounded limits enforced by the folder broker on list/read/write operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderQuotas {
    pub max_file_bytes: u64,
    pub max_list_entries: usize,
    pub max_cumulative_write_bytes: u64,
}

impl Default for FolderQuotas {
    fn default() -> Self {
        Self {
            max_file_bytes: 16 * 1024 * 1024,
            max_list_entries: 4096,
            max_cumulative_write_bytes: 128 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderEntryKind {
    File,
    Directory,
}

/// Safe relative directory entry returned to Apps (never exposes host paths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderEntry {
    pub name: String,
    pub kind: FolderEntryKind,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RootIdentity {
    pub device_id: u64,
    pub inode: u64,
    pub stable_identity: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageCleanup {
    /// `stage_dir/tmp_name` still refers to our own staged temp inode and may be unlinked on drop.
    UnlinkStagedTemp,
    /// `stage_dir/tmp_name` was published or swapped with a real host inode — NEVER unlink on drop!
    Disarmed,
}

/// A staged temporary file written and fsynced inside the deepest existing ancestor
/// directory of the granted root, before any missing subdirectories are created or
/// `renameat` publishes it. Automatically unlinked on drop ONLY while `cleanup` is armed.
pub(super) struct StagedFileWrite {
    rel_path: String,
    stage_dir: OwnedFd,
    tmp_name: CString,
    missing_dirs: Vec<String>,
    leaf: String,
    cleanup: StageCleanup,
}

impl Drop for StagedFileWrite {
    fn drop(&mut self) {
        if self.cleanup == StageCleanup::UnlinkStagedTemp {
            unsafe {
                libc::unlinkat(self.stage_dir.as_raw_fd(), self.tmp_name.as_ptr(), 0);
            }
        }
    }
}

/// Optional compare-and-swap precondition verified inside the publication boundary
/// right before `renameat` or `unlinkat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExpectedBase {
    /// Unconditional broker mutation (no CAS check).
    Any,
    /// Target file must not currently exist on host.
    Absent,
    /// Target file must currently exist with this exact SHA-256 digest.
    PresentHash([u8; 32]),
}

/// A verified, pinned directory descriptor bound to a grant's `(st_dev, st_ino, stable_identity)`.
/// All brokered operations anchor exclusively at `fd` via `openat`/`fstatat`/`renameat`/`unlinkat`.
pub struct PinnedRootDir {
    fd: OwnedFd,
    record: FolderGrantRecord,
}

impl PinnedRootDir {
    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub fn record(&self) -> &FolderGrantRecord {
        &self.record
    }

    /// Re-verifies `fstat(self.fd)` matches the pinned `(device_id, inode, stable_identity)`.
    pub fn verify_fd_identity(&self) -> Result<()> {
        let actual = fd_identity(self.fd.as_raw_fd())?;
        check_identity(&self.record, &actual)
    }

    /// Lists regular files and directories inside `rel_path` without following symlinks.
    pub fn list_dir(&self, rel_path: &str, max_entries: usize) -> Result<Vec<FolderEntry>> {
        let parts = parse_dir_components(rel_path)?;
        let target_fd = self.open_subdir(&parts)?;
        list_dir_fd(target_fd.as_raw_fd(), max_entries)
    }

    /// Reads a regular file at `rel_path` strictly via `openat(..., O_NOFOLLOW)`.
    pub fn read_file(&self, rel_path: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let (parent_parts, leaf) = parse_file_components(rel_path)?;
        let parent_fd = self.open_subdir(&parent_parts)?;
        read_file_at(parent_fd.as_raw_fd(), &leaf, max_bytes)
    }

    /// Stages and `sync_all`s file bytes into a hidden temp file in the deepest existing
    /// ancestor directory WITHOUT creating any missing subdirectories yet.
    pub(super) fn stage_file_write(&self, rel_path: &str, bytes: &[u8]) -> Result<StagedFileWrite> {
        let (parent_parts, leaf) = parse_file_components(rel_path)?;
        let (stage_dir, missing_dirs) = self.open_deepest_existing_subdir(&parent_parts)?;
        if missing_dirs.is_empty() {
            let leaf_c = cstring_name(&leaf)?;
            validate_writable_target_at(stage_dir.as_raw_fd(), &leaf_c)?;
        }

        let tmp_name = temp_stage_name();
        let tmp_c = cstring_name(&tmp_name)?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let raw = unsafe {
            libc::openat(
                stage_dir.as_raw_fd(),
                tmp_c.as_ptr(),
                flags,
                0o600 as libc::c_uint,
            )
        };
        if raw < 0 {
            return Err(map_open_nofollow_errno(std::io::Error::last_os_error()));
        }
        let tmp_fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let staged = StagedFileWrite {
            rel_path: rel_path.to_string(),
            stage_dir,
            tmp_name: tmp_c,
            missing_dirs,
            leaf,
            cleanup: StageCleanup::UnlinkStagedTemp,
        };
        let mut file = File::from(tmp_fd);
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        Ok(staged)
    }

    /// Publishes a previously staged write strictly inside the caller's serialized
    /// revocation/publication boundary. Creates any missing parent directories only
    /// after the caller has fenced active grant status and root identity, checks any
    /// CAS precondition, executes `renameat`, and distinguishes post-publication
    /// durability sync failures from pre-publication failures.
    pub(super) fn publish_staged_write<FPre, FPost>(
        &self,
        staged: &mut StagedFileWrite,
        expected_base: ExpectedBase,
        max_file_bytes: u64,
        before_rename_inside_lock: FPre,
        after_exchange: FPost,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
        FPost: FnOnce(),
    {
        let leaf_c = cstring_name(&staged.leaf)?;
        let (parent_fd, created_dirs) = if staged.missing_dirs.is_empty() {
            (dup_cloexec(staged.stage_dir.as_raw_fd())?, Vec::new())
        } else {
            // If CAS expects an existing file, verify whether the parent even exists
            // before creating any directories so a conflict leaves zero side effects.
            if matches!(expected_base, ExpectedBase::PresentHash(_)) {
                match self.open_subdir_from(staged.stage_dir.as_raw_fd(), &staged.missing_dirs) {
                    Ok(existing_parent) => (existing_parent, Vec::new()),
                    Err(FolderGrantError::FileNotFound) => {
                        return Err(FolderGrantError::Conflict {
                            path: staged.rel_path.clone(),
                            reason: "file was deleted concurrently on host".to_string(),
                        });
                    }
                    Err(err) => return Err(err),
                }
            } else {
                open_or_create_subdir_from(staged.stage_dir.as_raw_fd(), &staged.missing_dirs)?
            }
        };

        validate_writable_target_at(parent_fd.as_raw_fd(), &leaf_c)?;
        verify_expected_base_at(
            parent_fd.as_raw_fd(),
            &staged.leaf,
            &staged.rel_path,
            expected_base,
            max_file_bytes,
        )?;

        before_rename_inside_lock()?;

        match expected_base {
            ExpectedBase::Any => {
                if unsafe {
                    libc::renameat(
                        staged.stage_dir.as_raw_fd(),
                        staged.tmp_name.as_ptr(),
                        parent_fd.as_raw_fd(),
                        leaf_c.as_ptr(),
                    )
                } != 0
                {
                    return Err(map_errno(std::io::Error::last_os_error()));
                }
                // Publication crossed: the temp file is now live at the destination path.
                staged.cleanup = StageCleanup::Disarmed;
            }
            ExpectedBase::Absent => {
                // Strictly atomic no-replace publication (`renameat2(RENAME_NOREPLACE)` /
                // `renameatx_np(RENAME_EXCL)` or `linkat`): fails with EEXIST if a host file
                // appeared concurrently, and fails cleanly with `UnsupportedAtomicCas` if the
                // filesystem lacks atomic no-replace (never non-atomically creating+copying).
                publish_no_replace(staged, parent_fd.as_raw_fd(), &leaf_c)?;
            }
            ExpectedBase::PresentHash(expected_hash) => {
                // Strictly atomic exchange (`renameat2(RENAME_EXCHANGE)` on Linux,
                // `renameatx_np(RENAME_SWAP)` on macOS). Disarms `staged.cleanup` immediately
                // once exchange moves the real host inode into `stage_dir/tmp_name` so Drop
                // can NEVER unlink a displaced host file.
                publish_swap_verified(
                    staged,
                    parent_fd.as_raw_fd(),
                    &leaf_c,
                    expected_hash,
                    max_file_bytes,
                    after_exchange,
                )?;
            }
        }

        sync_post_publish_fd(parent_fd.as_raw_fd(), "parent directory")?;
        if !staged.missing_dirs.is_empty() {
            sync_post_publish_fd(staged.stage_dir.as_raw_fd(), "staging ancestor directory")?;
        }
        for dir_fd in &created_dirs {
            sync_post_publish_fd(dir_fd.as_raw_fd(), "created ancestor directory")?;
        }
        Ok(())
    }

    /// Atomically stages, fsyncs, invokes `before_publish` (grant + identity fence),
    /// and renames into place through the held parent directory descriptor.
    pub fn write_file_atomic<F>(
        &self,
        rel_path: &str,
        bytes: &[u8],
        before_publish: F,
    ) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        let mut staged = self.stage_file_write(rel_path, bytes)?;
        before_publish()?;
        self.publish_staged_write(&mut staged, ExpectedBase::Any, u64::MAX, || Ok(()), || {})
    }

    /// Unlinks a regular file at `rel_path` strictly through the held parent descriptor,
    /// optionally verifying a CAS base hash via atomic quarantine-rename + post-rename hash
    /// check so a concurrent native host edit is restored (or preserved under a visible
    /// recovery filename if restore cannot clobber a newer host file) instead of ever lost.
    pub(super) fn remove_file_checked<FPre, FPost>(
        &self,
        rel_path: &str,
        expected_base: ExpectedBase,
        max_file_bytes: u64,
        before_unlink_inside_lock: FPre,
        after_quarantine: FPost,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
        FPost: FnOnce(),
    {
        let (parent_parts, leaf) = parse_file_components(rel_path)?;
        let parent_fd = self.open_subdir(&parent_parts)?;
        let leaf_c = cstring_name(&leaf)?;
        let stat = fstatat_nofollow(parent_fd.as_raw_fd(), &leaf_c)?;
        if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(FolderGrantError::UnsafeEntry(
                "only regular files may be removed through folder broker".to_string(),
            ));
        }
        verify_expected_base_at(
            parent_fd.as_raw_fd(),
            &leaf,
            rel_path,
            expected_base,
            max_file_bytes,
        )?;
        before_unlink_inside_lock()?;
        match expected_base {
            ExpectedBase::PresentHash(expected_hash) => {
                // Quarantine `leaf` via atomic `renameat` before unlinking so if a native
                // host editor modified `leaf` between the pre-check and this syscall, we
                // detect the hash mismatch on the quarantined file and restore or preserve it.
                let quarantine = temp_stage_name();
                let quarantine_c = cstring_name(&quarantine)?;
                if unsafe {
                    libc::renameat(
                        parent_fd.as_raw_fd(),
                        leaf_c.as_ptr(),
                        parent_fd.as_raw_fd(),
                        quarantine_c.as_ptr(),
                    )
                } != 0
                {
                    return Err(map_errno(std::io::Error::last_os_error()));
                }
                after_quarantine();
                let hash_matches =
                    match read_file_at(parent_fd.as_raw_fd(), &quarantine, max_file_bytes) {
                        Ok(bytes) => {
                            let actual: [u8; 32] = Sha256::digest(&bytes).into();
                            actual == expected_hash
                        }
                        Err(_) => false,
                    };
                if !hash_matches {
                    // Restore host's concurrently modified file using no-replace `linkat` so
                    // we never clobber an even newer file recreated at `leaf`.
                    if unsafe {
                        libc::linkat(
                            parent_fd.as_raw_fd(),
                            quarantine_c.as_ptr(),
                            parent_fd.as_raw_fd(),
                            leaf_c.as_ptr(),
                            0,
                        )
                    } == 0
                    {
                        unsafe {
                            libc::unlinkat(parent_fd.as_raw_fd(), quarantine_c.as_ptr(), 0);
                        }
                        return Err(FolderGrantError::Conflict {
                            path: rel_path.to_string(),
                            reason: "file was modified concurrently on host before removal; host edit preserved".to_string(),
                        });
                    }
                    // Restore could not re-link at `leaf` (e.g., a newer host file appeared at
                    // `leaf`). NEVER unlink the quarantined host inode — preserve it under a
                    // visible recovery filename and surface `PublishedRecoveryPreserved`.
                    let recovery_path = preserve_displaced_host_file(
                        parent_fd.as_raw_fd(),
                        &quarantine_c,
                        parent_fd.as_raw_fd(),
                        &leaf,
                        rel_path,
                    );
                    let _ = fsync_fd(parent_fd.as_raw_fd());
                    return Err(FolderGrantError::PublishedRecoveryPreserved {
                        path: rel_path.to_string(),
                        recovery_path,
                        reason: "file was modified and replaced concurrently on host during removal; displaced host edit preserved".to_string(),
                    });
                }
                if unsafe { libc::unlinkat(parent_fd.as_raw_fd(), quarantine_c.as_ptr(), 0) } != 0 {
                    return Err(map_errno(std::io::Error::last_os_error()));
                }
            }
            ExpectedBase::Any | ExpectedBase::Absent => {
                if unsafe { libc::unlinkat(parent_fd.as_raw_fd(), leaf_c.as_ptr(), 0) } != 0 {
                    return Err(map_errno(std::io::Error::last_os_error()));
                }
            }
        }
        sync_post_publish_fd(parent_fd.as_raw_fd(), "parent directory")?;
        Ok(())
    }

    /// Unlinks a regular file at `rel_path` strictly through the held parent descriptor.
    pub fn remove_file(&self, rel_path: &str) -> Result<()> {
        self.remove_file_checked(rel_path, ExpectedBase::Any, u64::MAX, || Ok(()), || {})
    }

    fn open_subdir(&self, parts: &[String]) -> Result<OwnedFd> {
        self.open_subdir_from(self.fd.as_raw_fd(), parts)
    }

    fn open_subdir_from(&self, start_fd: RawFd, parts: &[String]) -> Result<OwnedFd> {
        let mut current = dup_cloexec(start_fd)?;
        for part in parts {
            let name = cstring_name(part)?;
            current = open_dir_at(current.as_raw_fd(), &name)?;
        }
        Ok(current)
    }

    fn open_deepest_existing_subdir(&self, parts: &[String]) -> Result<(OwnedFd, Vec<String>)> {
        let mut current = dup_cloexec(self.fd.as_raw_fd())?;
        for (idx, part) in parts.iter().enumerate() {
            let name = cstring_name(part)?;
            match open_dir_at(current.as_raw_fd(), &name) {
                Ok(next) => current = next,
                Err(FolderGrantError::FileNotFound) => {
                    return Ok((current, parts[idx..].to_vec()));
                }
                Err(err) => return Err(err),
            }
        }
        Ok((current, Vec::new()))
    }
}

fn open_or_create_subdir_from(
    start_fd: RawFd,
    parts: &[String],
) -> Result<(OwnedFd, Vec<OwnedFd>)> {
    let mut current = dup_cloexec(start_fd)?;
    let mut created_parents = Vec::new();
    for part in parts {
        let name = cstring_name(part)?;
        match open_dir_at(current.as_raw_fd(), &name) {
            Ok(next) => current = next,
            Err(FolderGrantError::FileNotFound) => {
                if unsafe { libc::mkdirat(current.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() != std::io::ErrorKind::AlreadyExists {
                        return Err(map_errno(err));
                    }
                } else {
                    created_parents.push(dup_cloexec(current.as_raw_fd())?);
                }
                current = open_dir_at(current.as_raw_fd(), &name)?;
            }
            Err(err) => return Err(err),
        }
    }
    Ok((current, created_parents))
}

fn validate_writable_target_at(parent_fd: RawFd, leaf_c: &CStr) -> Result<()> {
    match fstatat_nofollow(parent_fd, leaf_c) {
        Ok(stat) => {
            if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
                return Err(FolderGrantError::UnsafeEntry(
                    "refusing to overwrite non-regular entry (symlink/dir/special)".to_string(),
                ));
            }
            if stat.st_nlink > 1 {
                return Err(FolderGrantError::UnsafeEntry(
                    "refusing to write through hard-link alias (nlink > 1)".to_string(),
                ));
            }
            Ok(())
        }
        Err(FolderGrantError::FileNotFound) => Ok(()),
        Err(err) => Err(err),
    }
}

fn verify_expected_base_at(
    parent_fd: RawFd,
    leaf: &str,
    rel_path: &str,
    expected_base: ExpectedBase,
    max_file_bytes: u64,
) -> Result<()> {
    match expected_base {
        ExpectedBase::Any => Ok(()),
        ExpectedBase::Absent => {
            let leaf_c = cstring_name(leaf)?;
            match fstatat_nofollow(parent_fd, &leaf_c) {
                Err(FolderGrantError::FileNotFound) => Ok(()),
                Ok(_) => Err(FolderGrantError::Conflict {
                    path: rel_path.to_string(),
                    reason: "file was created concurrently on host".to_string(),
                }),
                Err(err) => Err(err),
            }
        }
        ExpectedBase::PresentHash(expected_hash) => {
            match read_file_at(parent_fd, leaf, max_file_bytes) {
                Ok(live_bytes) => {
                    let actual_hash: [u8; 32] = Sha256::digest(&live_bytes).into();
                    if actual_hash != expected_hash {
                        return Err(FolderGrantError::Conflict {
                            path: rel_path.to_string(),
                            reason: "file was modified concurrently on host".to_string(),
                        });
                    }
                    Ok(())
                }
                Err(FolderGrantError::FileNotFound) => Err(FolderGrantError::Conflict {
                    path: rel_path.to_string(),
                    reason: "file was deleted concurrently on host".to_string(),
                }),
                Err(err) => Err(err),
            }
        }
    }
}

/// Atomically publishes a newly created file without ever overwriting an existing target.
/// Uses `renameat2(RENAME_NOREPLACE)` / `renameatx_np(RENAME_EXCL)` with an atomic `linkat`
/// alternative; fails cleanly with `UnsupportedAtomicCas` if the filesystem supports neither
/// (never falls back to non-atomic `O_CREAT|O_EXCL` create-and-copy).
fn publish_no_replace(staged: &mut StagedFileWrite, parent_fd: RawFd, leaf_c: &CStr) -> Result<()> {
    let stage_dir = staged.stage_dir.as_raw_fd();
    match atomic_rename_noreplace(stage_dir, &staged.tmp_name, parent_fd, leaf_c) {
        Ok(()) => {
            staged.cleanup = StageCleanup::Disarmed;
            return Ok(());
        }
        Err(err) if err.raw_os_error() == Some(libc::EEXIST) => {
            return Err(FolderGrantError::Conflict {
                path: staged.rel_path.clone(),
                reason: "file was created concurrently on host; host file preserved".to_string(),
            });
        }
        Err(err) if is_rename_unsupported_errno(err.raw_os_error()) => {}
        Err(err) => return Err(map_errno(err)),
    }

    if unsafe {
        libc::linkat(
            stage_dir,
            staged.tmp_name.as_ptr(),
            parent_fd,
            leaf_c.as_ptr(),
            0,
        )
    } == 0
    {
        staged.cleanup = StageCleanup::Disarmed;
        unsafe {
            libc::unlinkat(stage_dir, staged.tmp_name.as_ptr(), 0);
        }
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EEXIST) {
        Err(FolderGrantError::Conflict {
            path: staged.rel_path.clone(),
            reason: "file was created concurrently on host; host file preserved".to_string(),
        })
    } else if is_linkat_unsupported_errno(err.raw_os_error()) {
        Err(FolderGrantError::UnsupportedAtomicCas(
            "filesystem lacks atomic no-replace publication (RENAME_NOREPLACE/RENAME_EXCL/linkat)"
                .to_string(),
        ))
    } else {
        Err(map_errno(err))
    }
}

fn is_notsup_errno(errno: i32) -> bool {
    errno == libc::ENOTSUP || errno == libc::EOPNOTSUPP
}

fn is_rename_unsupported_errno(errno: Option<i32>) -> bool {
    matches!(
        errno,
        Some(e) if e == libc::ENOSYS || e == libc::EINVAL || is_notsup_errno(e)
    )
}

fn is_linkat_unsupported_errno(errno: Option<i32>) -> bool {
    matches!(
        errno,
        Some(e) if e == libc::EPERM || e == libc::EXDEV || e == libc::ENOSYS || is_notsup_errno(e)
    )
}

fn is_exchange_unsupported_errno(errno: Option<i32>) -> bool {
    matches!(
        errno,
        Some(e) if e == libc::ENOSYS || e == libc::EINVAL || e == libc::EXDEV || is_notsup_errno(e)
    )
}

/// Atomically swaps `stage_dir/tmp_name` and `parent_fd/leaf_c` (`renameatx_np(RENAME_SWAP)`
/// on macOS, `renameat2(RENAME_EXCHANGE)` on Linux), then verifies the swapped-out host file
/// matches `expected_hash`.
///
/// Immediately disarms `staged.cleanup` once the atomic swap moves the real host inode into
/// `stage_dir/tmp_name` so `StagedFileWrite::drop` can NEVER unlink a displaced host file.
/// If a concurrent host edit is detected:
/// - If `leaf_c` still points to `staged_ino` and the reverse swap succeeds, the host file is
///   restored cleanly to `leaf_c` and `FolderGrantError::Conflict` is returned.
/// - Otherwise (another host edit already replaced `leaf_c`, or reverse swap failed), the
///   displaced host inode is moved non-clobberingly to a visible recovery filename
///   (`<leaf>.chariox-conflict-<hex>`) and `FolderGrantError::PublishedRecoveryPreserved` is
///   returned with BOTH host edits preserved.
///
/// Fails cleanly with `FolderGrantError::UnsupportedAtomicCas` if the filesystem does not
/// support atomic exchange (no racy backup-rename fallback).
fn publish_swap_verified<FPost>(
    staged: &mut StagedFileWrite,
    parent_fd: RawFd,
    leaf_c: &CStr,
    expected_hash: [u8; 32],
    max_file_bytes: u64,
    after_exchange: FPost,
) -> Result<()>
where
    FPost: FnOnce(),
{
    let stage_dir = staged.stage_dir.as_raw_fd();
    let staged_ino = fstatat_nofollow(stage_dir, &staged.tmp_name)?.st_ino;
    match atomic_swap_entries(stage_dir, &staged.tmp_name, parent_fd, leaf_c) {
        Ok(()) => {
            // CRITICAL: `stage_dir/tmp_name` now holds the displaced LIVE HOST FILE!
            // Disarm temp-file drop cleanup immediately so no error/panic/early-return can
            // ever unlink the host's file.
            staged.cleanup = StageCleanup::Disarmed;
            after_exchange();

            let hash_matches = match read_file_at_cstr(stage_dir, &staged.tmp_name, max_file_bytes)
            {
                Ok(old_bytes) => {
                    let actual: [u8; 32] = Sha256::digest(&old_bytes).into();
                    actual == expected_hash
                }
                Err(_) => false,
            };
            if hash_matches {
                // Displaced file matched the exact expected base hash; safe to remove old copy.
                unsafe {
                    libc::unlinkat(stage_dir, staged.tmp_name.as_ptr(), 0);
                }
                return Ok(());
            }

            // Concurrent host edit detected! Restore host's exact file to `leaf_c` ONLY if
            // `leaf_c` still holds our `staged_ino` (never clobbering an even newer host file).
            let restored = match fstatat_nofollow(parent_fd, leaf_c) {
                Ok(cur_leaf) if cur_leaf.st_ino == staged_ino => {
                    atomic_swap_entries(stage_dir, &staged.tmp_name, parent_fd, leaf_c).is_ok()
                }
                _ => false,
            };
            if restored {
                // Verify `stage_dir/tmp_name` once again refers to our own staged temp inode
                // before re-arming Drop cleanup.
                if fstatat_nofollow(stage_dir, &staged.tmp_name)
                    .is_ok_and(|st| st.st_ino == staged_ino)
                {
                    staged.cleanup = StageCleanup::UnlinkStagedTemp;
                }
                return Err(FolderGrantError::Conflict {
                    path: staged.rel_path.clone(),
                    reason: "file was modified concurrently on host; host edit preserved"
                        .to_string(),
                });
            }

            // Restore could not safely swap back (e.g., another concurrent host edit replaced
            // `leaf_c` in the post-exchange window). NEVER unlink `stage_dir/tmp_name` — move
            // the displaced host inode to a visible recovery path and keep cleanup disarmed.
            let recovery_path = preserve_displaced_host_file(
                stage_dir,
                &staged.tmp_name,
                parent_fd,
                &staged.leaf,
                &staged.rel_path,
            );
            let _ = fsync_fd(parent_fd);
            if !staged.missing_dirs.is_empty() {
                let _ = fsync_fd(stage_dir);
            }
            Err(FolderGrantError::PublishedRecoveryPreserved {
                path: staged.rel_path.clone(),
                recovery_path,
                reason: "file was modified and replaced concurrently on host during CAS swap; displaced host edit preserved".to_string(),
            })
        }
        Err(err) if err.raw_os_error() == Some(libc::ENOENT) => Err(FolderGrantError::Conflict {
            path: staged.rel_path.clone(),
            reason: "file was deleted concurrently on host".to_string(),
        }),
        Err(err) if is_exchange_unsupported_errno(err.raw_os_error()) => {
            Err(FolderGrantError::UnsupportedAtomicCas(
                "filesystem lacks atomic exchange (RENAME_EXCHANGE/RENAME_SWAP)".to_string(),
            ))
        }
        Err(err) => Err(map_errno(err)),
    }
}

/// Moves a displaced host inode at `src_dir/src_name` non-clobberingly to a visible sibling
/// recovery file (`<leaf>.chariox-conflict-<16hex>`) inside `parent_fd`. If renaming into
/// `parent_fd` fails, leaves the displaced host inode untouched at `src_dir/src_name` and
/// returns its relative/leaf name so zero host data is ever deleted.
fn preserve_displaced_host_file(
    src_dir: RawFd,
    src_name: &CStr,
    parent_fd: RawFd,
    leaf: &str,
    rel_path: &str,
) -> String {
    let recovery_leaf = conflict_recovery_name(leaf);
    if let Ok(recovery_c) = cstring_name(&recovery_leaf) {
        if atomic_rename_noreplace(src_dir, src_name, parent_fd, &recovery_c).is_ok() {
            return sibling_rel_path(rel_path, &recovery_leaf);
        }
        if unsafe {
            libc::linkat(
                src_dir,
                src_name.as_ptr(),
                parent_fd,
                recovery_c.as_ptr(),
                0,
            )
        } == 0
        {
            unsafe {
                libc::unlinkat(src_dir, src_name.as_ptr(), 0);
            }
            return sibling_rel_path(rel_path, &recovery_leaf);
        }
    }
    let fallback_leaf = src_name.to_string_lossy();
    sibling_rel_path(rel_path, &fallback_leaf)
}

fn conflict_recovery_name(leaf: &str) -> String {
    let mut rnd = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut rnd);
    let mut out = String::with_capacity(leaf.len() + 34);
    out.push_str(leaf);
    out.push_str(".chariox-conflict-");
    for byte in rnd {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn sibling_rel_path(rel_path: &str, new_leaf: &str) -> String {
    match rel_path.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{new_leaf}"),
        None => new_leaf.to_string(),
    }
}

#[cfg(target_os = "macos")]
fn atomic_rename_noreplace(
    from_dir: RawFd,
    from_name: &CStr,
    to_dir: RawFd,
    to_name: &CStr,
) -> std::io::Result<()> {
    extern "C" {
        fn renameatx_np(
            fromfd: libc::c_int,
            from: *const libc::c_char,
            tofd: libc::c_int,
            to: *const libc::c_char,
            flags: libc::c_uint,
        ) -> libc::c_int;
    }
    const RENAME_EXCL: libc::c_uint = 0x0000_0004;
    let rc = unsafe {
        renameatx_np(
            from_dir,
            from_name.as_ptr(),
            to_dir,
            to_name.as_ptr(),
            RENAME_EXCL,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn atomic_rename_noreplace(
    from_dir: RawFd,
    from_name: &CStr,
    to_dir: RawFd,
    to_name: &CStr,
) -> std::io::Result<()> {
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            from_dir,
            from_name.as_ptr(),
            to_dir,
            to_name.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn atomic_rename_noreplace(
    _from_dir: RawFd,
    _from_name: &CStr,
    _to_dir: RawFd,
    _to_name: &CStr,
) -> std::io::Result<()> {
    Err(std::io::Error::from_raw_os_error(libc::ENOSYS))
}

#[cfg(target_os = "macos")]
fn atomic_swap_entries(
    from_dir: RawFd,
    from_name: &CStr,
    to_dir: RawFd,
    to_name: &CStr,
) -> std::io::Result<()> {
    extern "C" {
        fn renameatx_np(
            fromfd: libc::c_int,
            from: *const libc::c_char,
            tofd: libc::c_int,
            to: *const libc::c_char,
            flags: libc::c_uint,
        ) -> libc::c_int;
    }
    const RENAME_SWAP: libc::c_uint = 0x0000_0002;
    let rc = unsafe {
        renameatx_np(
            from_dir,
            from_name.as_ptr(),
            to_dir,
            to_name.as_ptr(),
            RENAME_SWAP,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn atomic_swap_entries(
    from_dir: RawFd,
    from_name: &CStr,
    to_dir: RawFd,
    to_name: &CStr,
) -> std::io::Result<()> {
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            from_dir,
            from_name.as_ptr(),
            to_dir,
            to_name.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn atomic_swap_entries(
    _from_dir: RawFd,
    _from_name: &CStr,
    _to_dir: RawFd,
    _to_name: &CStr,
) -> std::io::Result<()> {
    Err(std::io::Error::from_raw_os_error(libc::ENOSYS))
}

pub(super) fn sync_post_publish_fd(fd: RawFd, label: &str) -> Result<()> {
    fsync_fd(fd).map_err(|err| {
        FolderGrantError::PublishedSyncUncertain(format!(
            "mutation published before {label} fsync failed: {err}"
        ))
    })
}

/// Probes the `(st_dev, st_ino, stable_identity)` of an absolute canonical directory path.
pub(super) fn probe_root_identity(canonical_root: &Path) -> Result<RootIdentity> {
    let fd = open_dir_chain(canonical_root).map_err(|err| match err {
        FolderGrantError::GrantIdentityMismatch => FolderGrantError::InvalidPath(
            "granted folder path contains symlinks or non-directory components".to_string(),
        ),
        other => other,
    })?;
    fd_identity(fd.as_raw_fd())
}

/// Opens `record.root_path` component-by-component with `O_NOFOLLOW | O_DIRECTORY`
/// and verifies `(st_dev, st_ino, stable_identity)` matches the stored grant.
pub fn open_verified_root(record: &FolderGrantRecord) -> Result<PinnedRootDir> {
    let fd = open_dir_chain(&record.root_path).map_err(|err| match err {
        FolderGrantError::FileNotFound | FolderGrantError::UnsafeEntry(_) => {
            FolderGrantError::GrantIdentityMismatch
        }
        other => other,
    })?;
    let actual = fd_identity(fd.as_raw_fd())?;
    check_identity(record, &actual)?;
    Ok(PinnedRootDir {
        fd,
        record: record.clone(),
    })
}

/// Re-verifies that `record.root_path` still resolves (with `O_NOFOLLOW`) to the exact
/// `(st_dev, st_ino, stable_identity)` recorded at grant creation.
pub(super) fn verify_root_path_identity(record: &FolderGrantRecord) -> Result<()> {
    let _pinned = open_verified_root(record)?;
    Ok(())
}

fn check_identity(record: &FolderGrantRecord, actual: &RootIdentity) -> Result<()> {
    if actual.device_id != record.device_id || actual.inode != record.inode {
        return Err(FolderGrantError::GrantIdentityMismatch);
    }
    // Fail closed across restarts when stable creation/generation identity cannot be proved
    // (docs/APP_EXTERNAL_FILES.md: never trust device+inode alone against inode recycling).
    if record.stable_identity.is_empty()
        || actual.stable_identity.is_empty()
        || actual.stable_identity != record.stable_identity
    {
        return Err(FolderGrantError::GrantIdentityMismatch);
    }
    Ok(())
}

fn open_dir_chain(abs_path: &Path) -> Result<OwnedFd> {
    if !abs_path.is_absolute() {
        return Err(FolderGrantError::InvalidPath(
            "root path must be absolute".to_string(),
        ));
    }
    let root_c = CString::new("/").expect("constant root");
    let raw = unsafe { libc::open(root_c.as_ptr(), dir_open_flags()) };
    let mut current = wrap_fd(raw)?;
    for comp in abs_path.components() {
        match comp {
            Component::RootDir => {}
            Component::Normal(name) => {
                let name_c = cstring_os(name)?;
                current = open_dir_at(current.as_raw_fd(), &name_c)?;
            }
            _ => {
                return Err(FolderGrantError::InvalidPath(
                    "root path contains traversal components".to_string(),
                ));
            }
        }
    }
    Ok(current)
}

fn open_dir_at(dirfd: RawFd, name: &CStr) -> Result<OwnedFd> {
    let raw = unsafe { libc::openat(dirfd, name.as_ptr(), dir_open_flags()) };
    if raw < 0 {
        let err = std::io::Error::last_os_error();
        return Err(map_open_nofollow_errno(err));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn dir_open_flags() -> libc::c_int {
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC
}

fn parse_dir_components(rel_path: &str) -> Result<Vec<String>> {
    if rel_path.is_empty() || rel_path == "." {
        return Ok(Vec::new());
    }
    parse_strict_components(rel_path)
}

fn parse_file_components(rel_path: &str) -> Result<(Vec<String>, String)> {
    let mut parts = parse_strict_components(rel_path)?;
    let leaf = parts.pop().ok_or_else(|| {
        FolderGrantError::InvalidPath("file path must name a file inside the grant".to_string())
    })?;
    Ok((parts, leaf))
}

fn parse_strict_components(rel_path: &str) -> Result<Vec<String>> {
    if rel_path.is_empty() {
        return Err(FolderGrantError::InvalidPath(
            "path must not be empty".to_string(),
        ));
    }
    if rel_path.bytes().any(|b| b == 0) {
        return Err(FolderGrantError::InvalidPath(
            "path must not contain NUL bytes".to_string(),
        ));
    }
    if rel_path.starts_with('/') {
        return Err(FolderGrantError::InvalidPath(
            "absolute paths are refused".to_string(),
        ));
    }
    if rel_path.ends_with('/') {
        return Err(FolderGrantError::InvalidPath(
            "trailing slash / empty path component is refused".to_string(),
        ));
    }
    let mut out = Vec::new();
    for segment in rel_path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(FolderGrantError::InvalidPath(format!(
                "unsafe path component: '{segment}'"
            )));
        }
        out.push(segment.to_string());
    }
    if out.len() > 64 {
        return Err(FolderGrantError::InvalidPath(
            "path exceeds maximum nesting depth".to_string(),
        ));
    }
    Ok(out)
}

fn list_dir_fd(dirfd: RawFd, max_entries: usize) -> Result<Vec<FolderEntry>> {
    let dup = dup_cloexec(dirfd)?;
    let dir_ptr = unsafe { libc::fdopendir(dup.as_raw_fd()) };
    if dir_ptr.is_null() {
        return Err(FolderGrantError::Io(std::io::Error::last_os_error()));
    }
    // Ownership of `dup` transferred to `dir_ptr` (closed by `closedir`).
    std::mem::forget(dup);

    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            unsafe {
                libc::closedir(self.0);
            }
        }
    }
    let guard = DirGuard(dir_ptr);
    let mut entries = Vec::new();
    loop {
        clear_errno();
        let entry = unsafe { libc::readdir(guard.0) };
        if entry.is_null() {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error().unwrap_or(0) != 0 {
                return Err(FolderGrantError::Io(err));
            }
            break;
        }
        let name_c = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let name_bytes = name_c.to_bytes();
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        let Ok(name) = std::str::from_utf8(name_bytes) else {
            continue;
        };
        let stat = match fstatat_nofollow(dirfd, name_c) {
            Ok(st) => st,
            Err(FolderGrantError::FileNotFound) => continue,
            Err(err) => return Err(err),
        };
        let kind = match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => FolderEntryKind::File,
            libc::S_IFDIR => FolderEntryKind::Directory,
            // Never expose symlinks, sockets, FIFOs, or device nodes.
            _ => continue,
        };
        if entries.len() >= max_entries {
            return Err(FolderGrantError::QuotaExceeded(format!(
                "directory listing exceeds max_list_entries ({max_entries})"
            )));
        }
        entries.push(FolderEntry {
            name: name.to_string(),
            kind,
            size: if kind == FolderEntryKind::File {
                stat.st_size.max(0) as u64
            } else {
                0
            },
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

fn read_file_at(parent_fd: RawFd, leaf: &str, max_bytes: u64) -> Result<Vec<u8>> {
    let leaf_c = cstring_name(leaf)?;
    read_file_at_cstr(parent_fd, &leaf_c, max_bytes)
}

fn read_file_at_cstr(parent_fd: RawFd, leaf_c: &CStr, max_bytes: u64) -> Result<Vec<u8>> {
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(parent_fd, leaf_c.as_ptr(), flags) };
    if raw < 0 {
        return Err(map_open_nofollow_errno(std::io::Error::last_os_error()));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let stat = fstat_fd(fd.as_raw_fd())?;
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(FolderGrantError::UnsafeEntry(
            "target is not a regular file".to_string(),
        ));
    }
    let size = stat.st_size.max(0) as u64;
    if size > max_bytes {
        return Err(FolderGrantError::QuotaExceeded(format!(
            "file size {size} exceeds max_file_bytes ({max_bytes})"
        )));
    }
    let mut file = File::from(fd);
    let mut buf = Vec::with_capacity((size as usize).min(64 * 1024));
    let mut handle = (&mut file).take(max_bytes.saturating_add(1));
    handle.read_to_end(&mut buf)?;
    if (buf.len() as u64) > max_bytes {
        return Err(FolderGrantError::QuotaExceeded(format!(
            "file exceeded max_file_bytes ({max_bytes}) during read"
        )));
    }
    Ok(buf)
}

fn temp_stage_name() -> String {
    let mut rnd = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut rnd);
    let mut out = String::with_capacity(28);
    out.push_str(".chariox-stage-");
    for byte in rnd {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn fd_identity(fd: RawFd) -> Result<RootIdentity> {
    let stat = fstat_fd(fd)?;
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        return Err(FolderGrantError::UnsafeEntry(
            "granted root is not a directory".to_string(),
        ));
    }
    let stable_identity = read_stable_identity(fd, &stat);
    Ok(RootIdentity {
        device_id: stat.st_dev as u64,
        inode: stat.st_ino,
        stable_identity,
    })
}

#[cfg(target_os = "macos")]
fn read_stable_identity(_fd: RawFd, stat: &libc::stat) -> String {
    format!(
        "btime:{}:{}:{}",
        stat.st_dev, stat.st_birthtime, stat.st_birthtime_nsec
    )
}

#[cfg(target_os = "linux")]
fn read_stable_identity(fd: RawFd, _stat: &libc::stat) -> String {
    let mut stx: libc::statx = unsafe { std::mem::zeroed() };
    let empty = b"\0";
    let rc = unsafe {
        libc::statx(
            fd,
            empty.as_ptr().cast(),
            libc::AT_EMPTY_PATH,
            libc::STATX_BTIME,
            &mut stx,
        )
    };
    if rc == 0 && (stx.stx_mask & libc::STATX_BTIME) != 0 {
        format!(
            "btime:{}:{}:{}:{}",
            stx.stx_dev_major, stx.stx_dev_minor, stx.stx_btime.tv_sec, stx.stx_btime.tv_nsec
        )
    } else {
        String::new()
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_stable_identity(_fd: RawFd, _stat: &libc::stat) -> String {
    String::new()
}

fn fstat_fd(fd: RawFd) -> Result<libc::stat> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut stat) } != 0 {
        return Err(map_errno(std::io::Error::last_os_error()));
    }
    Ok(stat)
}

fn fstatat_nofollow(dirfd: RawFd, name: &CStr) -> Result<libc::stat> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dirfd, name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(map_errno(std::io::Error::last_os_error()));
    }
    Ok(stat)
}

fn dup_cloexec(fd: RawFd) -> Result<OwnedFd> {
    let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    wrap_fd(raw)
}

fn fsync_fd(fd: RawFd) -> Result<()> {
    if unsafe { libc::fsync(fd) } != 0 {
        let err = std::io::Error::last_os_error();
        // Some virtual filesystems return EINVAL on directory fsync.
        if err.raw_os_error() != Some(libc::EINVAL) {
            return Err(FolderGrantError::Io(err));
        }
    }
    Ok(())
}

fn wrap_fd(raw: RawFd) -> Result<OwnedFd> {
    if raw < 0 {
        return Err(map_open_nofollow_errno(std::io::Error::last_os_error()));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn cstring_name(name: &str) -> Result<CString> {
    CString::new(name)
        .map_err(|_| FolderGrantError::InvalidPath("component contains NUL byte".to_string()))
}

fn cstring_os(name: &OsStr) -> Result<CString> {
    CString::new(name.as_bytes())
        .map_err(|_| FolderGrantError::InvalidPath("component contains NUL byte".to_string()))
}

fn map_open_nofollow_errno(err: std::io::Error) -> FolderGrantError {
    match err.raw_os_error() {
        Some(libc::ELOOP) => {
            FolderGrantError::UnsafeEntry("symlink traversal refused (O_NOFOLLOW)".to_string())
        }
        Some(libc::ENOTDIR) => {
            FolderGrantError::UnsafeEntry("expected directory component".to_string())
        }
        _ => map_errno(err),
    }
}

fn map_errno(err: std::io::Error) -> FolderGrantError {
    if err.kind() == std::io::ErrorKind::NotFound {
        FolderGrantError::FileNotFound
    } else {
        FolderGrantError::Io(err)
    }
}

#[cfg(target_os = "macos")]
fn clear_errno() {
    unsafe {
        *libc::__error() = 0;
    }
}

#[cfg(target_os = "linux")]
fn clear_errno() {
    unsafe {
        *libc::__errno_location() = 0;
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn clear_errno() {}
