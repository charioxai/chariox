use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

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
    staged_hash: [u8; 32],
    cleanup: StageCleanup,
}

/// Optional deterministic test hooks inside CAS post-exchange / post-quarantine intervals.
#[derive(Default)]
pub(super) struct CasPostHooks<'a> {
    pub after_exchange: Option<&'a mut dyn FnMut()>,
    pub after_hash_before_unlink: Option<&'a mut dyn FnMut()>,
    pub before_reverse_swap: Option<&'a mut dyn FnMut()>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFile {
    pub path: PathBuf,
    pub device: u64,
    pub inode: u64,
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

    fn open_regular(&self, rel_path: &str) -> Result<(File, u64, u64, u64)> {
        let (parent_parts, leaf) = parse_file_components(rel_path)?;
        let parent_fd = self.open_subdir(&parent_parts)?;
        let leaf_c = cstring_name(&leaf)?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        let raw = unsafe { libc::openat(parent_fd.as_raw_fd(), leaf_c.as_ptr(), flags) };
        if raw < 0 {
            return Err(map_open_nofollow_errno(std::io::Error::last_os_error()));
        }
        let file = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
        let there = file.metadata()?;
        if !there.is_file() {
            return Err(FolderGrantError::UnsafeEntry(
                "target is not a regular file".to_string(),
            ));
        }
        Ok((file, there.len(), there.dev(), there.ino()))
    }

    /// `length` bytes of a file from `offset` on, fewer at its end, and the size of the whole file.
    pub fn read_range(&self, rel_path: &str, offset: u64, length: u64) -> Result<(Vec<u8>, u64)> {
        let (mut file, size, ..) = self.open_regular(rel_path)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.take(length).read_to_end(&mut bytes)?;
        Ok((bytes, size))
    }

    /// Where a regular file of this folder lies on the host and which file it is, for a part of Chariox that reads it
    /// itself: whoever opens the path compares the identity. Never an answer to an App.
    pub fn host_file(&self, rel_path: &str) -> Result<HostFile> {
        let (_, _, device, inode) = self.open_regular(rel_path)?;
        let mut path = self.record.root_path.clone();
        path.extend(rel_path.split('/').filter(|part| !part.is_empty()));
        Ok(HostFile {
            path,
            device,
            inode,
        })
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
        let staged_hash: [u8; 32] = Sha256::digest(bytes).into();
        let staged = StagedFileWrite {
            rel_path: rel_path.to_string(),
            stage_dir,
            tmp_name: tmp_c,
            missing_dirs,
            leaf,
            staged_hash,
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
    pub(super) fn publish_staged_write<FPre>(
        &self,
        staged: &mut StagedFileWrite,
        expected_base: ExpectedBase,
        max_file_bytes: u64,
        before_rename_inside_lock: FPre,
        post_hooks: CasPostHooks<'_>,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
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
                    post_hooks,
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
        self.publish_staged_write(
            &mut staged,
            ExpectedBase::Any,
            u64::MAX,
            || Ok(()),
            CasPostHooks::default(),
        )
    }

    /// Unlinks a regular file at `rel_path` strictly through the held parent descriptor,
    /// optionally verifying a CAS base hash via atomic quarantine-rename + post-rename hash
    /// check so a concurrent native host edit is restored (or preserved under a visible
    /// recovery filename if restore cannot clobber a newer host file) instead of ever lost.
    pub(super) fn remove_file_checked<FPre>(
        &self,
        rel_path: &str,
        expected_base: ExpectedBase,
        max_file_bytes: u64,
        before_unlink_inside_lock: FPre,
        mut post_hooks: CasPostHooks<'_>,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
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
                // host editor modified `leaf` between the pre-check and this syscall — or
                // still holds an open write FD on the quarantined inode — we never lose the
                // editor's saved bytes.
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
                if let Some(hook) = post_hooks.after_exchange.as_mut() {
                    hook();
                }
                match verify_displaced_safe_to_unlink(
                    parent_fd.as_raw_fd(),
                    &quarantine_c,
                    expected_hash,
                    max_file_bytes,
                    post_hooks.after_hash_before_unlink.take(),
                ) {
                    DisplacedCheck::SafeToUnlink { _guard_fd } => {
                        if unsafe {
                            libc::unlinkat(parent_fd.as_raw_fd(), quarantine_c.as_ptr(), 0)
                        } != 0
                        {
                            return Err(map_errno(std::io::Error::last_os_error()));
                        }
                        drop(_guard_fd);
                    }
                    DisplacedCheck::PreserveForActiveWriter => {
                        // A native editor still holds an open write FD on the quarantined inode
                        // (or wrote to it after the hash read), or safe removal could not be
                        // established. NEVER unlink — preserve under a visible recovery path so
                        // any in-place save remains intact and discoverable.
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
                            reason: "quarantined host file has an active writer or changed before unlink; displaced host file preserved".to_string(),
                        });
                    }
                    DisplacedCheck::HashMismatch => {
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
        self.remove_file_checked(
            rel_path,
            ExpectedBase::Any,
            u64::MAX,
            || Ok(()),
            CasPostHooks::default(),
        )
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
fn publish_swap_verified(
    staged: &mut StagedFileWrite,
    parent_fd: RawFd,
    leaf_c: &CStr,
    expected_hash: [u8; 32],
    max_file_bytes: u64,
    mut post_hooks: CasPostHooks<'_>,
) -> Result<()> {
    let stage_dir = staged.stage_dir.as_raw_fd();
    let staged_stat = fstatat_nofollow(stage_dir, &staged.tmp_name)?;
    let (staged_dev, staged_ino) = (staged_stat.st_dev, staged_stat.st_ino);
    match atomic_swap_entries(stage_dir, &staged.tmp_name, parent_fd, leaf_c) {
        Ok(()) => {
            // CRITICAL: `stage_dir/tmp_name` now holds the displaced LIVE HOST FILE!
            // Disarm temp-file drop cleanup immediately so no error/panic/early-return can
            // ever unlink the host's file.
            staged.cleanup = StageCleanup::Disarmed;
            if let Some(hook) = post_hooks.after_exchange.as_mut() {
                hook();
            }

            match verify_displaced_safe_to_unlink(
                stage_dir,
                &staged.tmp_name,
                expected_hash,
                max_file_bytes,
                post_hooks.after_hash_before_unlink.take(),
            ) {
                DisplacedCheck::SafeToUnlink { _guard_fd } => {
                    // Displaced file matched the exact expected base hash with zero active
                    // writers on its inode; safe to remove the old copy while guard is held.
                    unsafe {
                        libc::unlinkat(stage_dir, staged.tmp_name.as_ptr(), 0);
                    }
                    drop(_guard_fd);
                    return Ok(());
                }
                DisplacedCheck::PreserveForActiveWriter => {
                    // A native editor holds an open write FD on the displaced inode (or wrote
                    // to it between hash read and unlink), or safe removal could not be
                    // established. NEVER unlink — preserve under a visible recovery filename so
                    // any in-place save remains intact and discoverable.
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
                    return Err(FolderGrantError::PublishedRecoveryPreserved {
                        path: staged.rel_path.clone(),
                        recovery_path,
                        reason: "displaced host inode has an active writer or changed before unlink; displaced host file preserved".to_string(),
                    });
                }
                DisplacedCheck::HashMismatch => {}
            }

            // Concurrent host edit detected! Restore host's exact file to `leaf_c` ONLY if
            // `leaf_c` still holds our `(staged_dev, staged_ino)` (never clobbering an even
            // newer host file).
            let attempted_reverse_swap = match fstatat_nofollow(parent_fd, leaf_c) {
                Ok(cur_leaf) if cur_leaf.st_dev == staged_dev && cur_leaf.st_ino == staged_ino => {
                    if let Some(hook) = post_hooks.before_reverse_swap.as_mut() {
                        hook();
                    }
                    atomic_swap_entries(stage_dir, &staged.tmp_name, parent_fd, leaf_c).is_ok()
                }
                _ => false,
            };
            if attempted_reverse_swap {
                // Verify `stage_dir/tmp_name` STILL refers to our exact untouched staged temp
                // inode (matching dev, ino, and staged_hash) AND establish full unlink safety
                // (zero open write FDs and zero writable shared mmaps on `staged_ino`!).
                // If an editor opened `leaf_c` (`staged_ino`) during the brief visible window
                // before the reverse swap — OR if a newer host save replaced `leaf_c` in the
                // gap — NEVER unlink `stage_dir/tmp_name`; preserve it under a visible recovery
                // path and return `PublishedRecoveryPreserved`!
                let same_staged_inode = fstatat_nofollow(stage_dir, &staged.tmp_name)
                    .is_ok_and(|st| st.st_dev == staged_dev && st.st_ino == staged_ino);
                if same_staged_inode {
                    if let DisplacedCheck::SafeToUnlink { _guard_fd } =
                        verify_displaced_safe_to_unlink(
                            stage_dir,
                            &staged.tmp_name,
                            staged.staged_hash,
                            max_file_bytes,
                            None,
                        )
                    {
                        unsafe {
                            libc::unlinkat(stage_dir, staged.tmp_name.as_ptr(), 0);
                        }
                        drop(_guard_fd);
                        return Err(FolderGrantError::Conflict {
                            path: staged.rel_path.clone(),
                            reason: "file was modified concurrently on host; host edit preserved"
                                .to_string(),
                        });
                    }
                }
            }

            // Restore could not safely swap back our exact untouched staged file (either another
            // host edit already replaced `leaf_c` before the identity check, OR replaced/edited
            // `leaf_c` between the identity check and the reverse swap). NEVER unlink or hide
            // `stage_dir/tmp_name` — move the displaced host inode to a visible recovery path
            // and keep cleanup disarmed.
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

enum DisplacedCheck {
    SafeToUnlink { _guard_fd: OwnedFd },
    HashMismatch,
    PreserveForActiveWriter,
}

fn verify_displaced_safe_to_unlink(
    dir_fd: RawFd,
    name_c: &CStr,
    expected_hash: [u8; 32],
    max_file_bytes: u64,
    after_hash_before_unlink: Option<&mut dyn FnMut()>,
) -> DisplacedCheck {
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(dir_fd, name_c.as_ptr(), flags) };
    if raw < 0 {
        return DisplacedCheck::PreserveForActiveWriter;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let Ok(st0) = fstat_fd(fd.as_raw_fd()) else {
        return DisplacedCheck::PreserveForActiveWriter;
    };
    if (st0.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return DisplacedCheck::PreserveForActiveWriter;
    }

    let Ok(bytes1) = read_fd_from_start(fd.as_raw_fd(), max_file_bytes) else {
        return DisplacedCheck::HashMismatch;
    };
    let hash1: [u8; 32] = Sha256::digest(&bytes1).into();
    if hash1 != expected_hash {
        return DisplacedCheck::HashMismatch;
    }

    // Hash matched expected_hash. Before unlinking, prove no native editor holds an open
    // write FD on this displaced inode and that no write occurs in the pre-unlink gap.
    let writer_guard = match acquire_no_open_writer_guard(fd.as_raw_fd(), &st0) {
        Ok(guard) => guard,
        Err(()) => {
            if let Some(hook) = after_hash_before_unlink {
                hook();
            }
            return DisplacedCheck::PreserveForActiveWriter;
        }
    };

    if let Some(hook) = after_hash_before_unlink {
        hook();
    }

    if !writer_guard.still_safe(fd.as_raw_fd(), &st0) {
        return DisplacedCheck::PreserveForActiveWriter;
    }
    let Ok(bytes2) = read_fd_from_start(fd.as_raw_fd(), max_file_bytes) else {
        return DisplacedCheck::PreserveForActiveWriter;
    };
    let hash2: [u8; 32] = Sha256::digest(&bytes2).into();
    if hash2 != expected_hash {
        return DisplacedCheck::PreserveForActiveWriter;
    }

    DisplacedCheck::SafeToUnlink { _guard_fd: fd }
}

fn read_fd_from_start(fd: RawFd, max_bytes: u64) -> Result<Vec<u8>> {
    if unsafe { libc::lseek(fd, 0, libc::SEEK_SET) } < 0 {
        return Err(map_errno(std::io::Error::last_os_error()));
    }
    let stat = fstat_fd(fd)?;
    let size = stat.st_size.max(0) as u64;
    if size > max_bytes {
        return Err(FolderGrantError::QuotaExceeded(format!(
            "file size {size} exceeds max_file_bytes ({max_bytes})"
        )));
    }
    let mut buf = Vec::with_capacity((size as usize).min(64 * 1024));
    let mut chunk = [0u8; 8192];
    loop {
        let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n > 0 {
            let count = n as usize;
            if (buf.len() as u64).saturating_add(count as u64) > max_bytes {
                return Err(FolderGrantError::QuotaExceeded(format!(
                    "file exceeded max_file_bytes ({max_bytes}) during read"
                )));
            }
            buf.extend_from_slice(&chunk[..count]);
        } else if n == 0 {
            break;
        } else {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(map_errno(err));
        }
    }
    Ok(buf)
}

enum NoOpenWriterGuard {
    #[cfg(target_os = "linux")]
    LinuxLease,
    ScanVerified,
}

impl NoOpenWriterGuard {
    fn still_safe(&self, fd: RawFd, st: &libc::stat) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Self::LinuxLease => unsafe { libc::fcntl(fd, libc::F_GETLEASE) == libc::F_RDLCK },
            Self::ScanVerified => {
                !inode_has_open_writer(st.st_dev, st.st_ino, fd, true).unwrap_or(true)
            }
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static INJECT_WRITER_INSPECTION_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, target_os = "macos"))]
std::thread_local! {
    static INJECT_POST_PUBLISH_SYNC_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, target_os = "linux"))]
std::thread_local! {
    static FORCE_NO_LEASE_FALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_inject_writer_inspection_failure_for_test(fail: bool) {
    INJECT_WRITER_INSPECTION_FAILURE.with(|c| c.set(fail));
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn set_inject_post_publish_sync_failure_for_test(fail: bool) {
    INJECT_POST_PUBLISH_SYNC_FAILURE.with(|c| c.set(fail));
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn set_force_no_lease_fallback_for_test(force: bool) {
    FORCE_NO_LEASE_FALLBACK.with(|c| c.set(force));
}

fn acquire_no_open_writer_guard(
    fd: RawFd,
    st: &libc::stat,
) -> std::result::Result<NoOpenWriterGuard, ()> {
    #[cfg(test)]
    if INJECT_WRITER_INSPECTION_FAILURE.with(std::cell::Cell::get) {
        return Err(());
    }

    #[cfg(target_os = "linux")]
    {
        #[cfg(test)]
        let skip_lease = FORCE_NO_LEASE_FALLBACK.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let skip_lease = false;

        if !skip_lease {
            // On Linux, `F_SETLEASE(F_RDLCK)` atomically verifies kernel-global
            // `inode->i_writecount == 0` across all processes, UIDs, open write FDs, AND
            // closed-FD writable shared memory mappings (`MAP_SHARED | PROT_WRITE`).
            let rc = unsafe { libc::fcntl(fd, libc::F_SETLEASE, libc::F_RDLCK) };
            if rc == 0 {
                return Ok(NoOpenWriterGuard::LinuxLease);
            }
            let errno = std::io::Error::last_os_error().raw_os_error();
            if errno == Some(libc::EAGAIN) {
                return Err(());
            }
        }
        // Filesystem does not support leases (e.g. EINVAL/EOPNOTSUPP/EACCES): fall back to
        // fail-closed scanning of `/proc/*/fd` and `/proc/*/maps` for open write descriptors
        // or shared file mappings on `(st_dev, st_ino)`.
        match inode_has_open_writer(st.st_dev, st.st_ino, fd, true) {
            Ok(false) => Ok(NoOpenWriterGuard::ScanVerified),
            Ok(true) | Err(()) => Err(()),
        }
    }

    #[cfg(target_os = "macos")]
    {
        match inode_has_open_writer(st.st_dev, st.st_ino, fd, true) {
            Ok(false) => Ok(NoOpenWriterGuard::ScanVerified),
            Ok(true) | Err(()) => Err(()),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (fd, st);
        Err(())
    }
}

#[cfg(target_os = "linux")]
fn is_vanished_proc_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::NotFound || err.raw_os_error() == Some(libc::ESRCH)
}

#[cfg(target_os = "linux")]
fn inode_has_open_writer(
    target_dev: libc::dev_t,
    target_ino: libc::ino_t,
    ignore_self_fd: RawFd,
    check_shared_mmaps: bool,
) -> std::result::Result<bool, ()> {
    #[cfg(test)]
    if INJECT_WRITER_INSPECTION_FAILURE.with(std::cell::Cell::get) {
        return Err(());
    }
    inode_has_open_writer_in_proc_root(
        Path::new("/proc"),
        target_dev,
        target_ino,
        ignore_self_fd,
        check_shared_mmaps,
    )
}

#[cfg(target_os = "linux")]
fn inode_has_open_writer_in_proc_root(
    proc_root: &Path,
    target_dev: libc::dev_t,
    target_ino: libc::ino_t,
    ignore_self_fd: RawFd,
    check_shared_mmaps: bool,
) -> std::result::Result<bool, ()> {
    let self_pid = std::process::id();
    let target_dev_major = libc::major(target_dev);
    let target_dev_minor = libc::minor(target_dev);
    let entries = std::fs::read_dir(proc_root).map_err(|_| ())?;
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let pid_dir = proc_root.join(pid.to_string());
        match std::fs::read_dir(pid_dir.join("fd")) {
            Ok(fd_dir) => {
                for fd_entry in fd_dir {
                    let fd_entry = match fd_entry {
                        Ok(e) => e,
                        Err(err) if is_vanished_proc_error(&err) => continue,
                        Err(_) => return Err(()),
                    };
                    let Some(fd_num) = fd_entry
                        .file_name()
                        .to_str()
                        .and_then(|s| s.parse::<RawFd>().ok())
                    else {
                        continue;
                    };
                    if pid == self_pid && fd_num == ignore_self_fd {
                        continue;
                    }
                    let fd_path = fd_entry.path();
                    let meta = match std::fs::metadata(&fd_path) {
                        Ok(m) => m,
                        Err(err) if is_vanished_proc_error(&err) => continue,
                        Err(_) => return Err(()),
                    };
                    use std::os::unix::fs::MetadataExt;
                    if meta.dev() != target_dev || meta.ino() != target_ino {
                        continue;
                    }
                    let Ok(info) =
                        std::fs::read_to_string(pid_dir.join("fdinfo").join(fd_num.to_string()))
                    else {
                        return Err(());
                    };
                    if let Some(flags_line) = info.lines().find_map(|l| l.strip_prefix("flags:")) {
                        if let Ok(flags) = i32::from_str_radix(flags_line.trim(), 8) {
                            if (flags & libc::O_ACCMODE) != libc::O_RDONLY {
                                return Ok(true);
                            }
                        }
                    }
                }
            }
            Err(err) if is_vanished_proc_error(&err) => {}
            Err(_) => {
                // Unreadable `/proc/<pid>/fd` (e.g. EACCES/EPERM): fail closed so unlink
                // safety is never assumed when another process could hold an open writer.
                return Err(());
            }
        }
        if check_shared_mmaps {
            match std::fs::read_to_string(pid_dir.join("maps")) {
                Ok(maps) => {
                    for line in maps.lines() {
                        let mut parts = line.split_whitespace();
                        let (_range, Some(perms), _offset, Some(dev_str), Some(ino_str)) = (
                            parts.next(),
                            parts.next(),
                            parts.next(),
                            parts.next(),
                            parts.next(),
                        ) else {
                            continue;
                        };
                        // Any shared file mapping (`s`, including temporarily read-only `r--s`
                        // via `mprotect(PROT_READ)` that can later be flipped back to `rw-s`
                        // even after closing the original FD) is treated as a potential writer.
                        if !perms.ends_with('s') {
                            continue;
                        }
                        let Ok(ino) = ino_str.parse::<u64>() else {
                            continue;
                        };
                        if ino != target_ino {
                            continue;
                        }
                        if let Some((maj_s, min_s)) = dev_str.split_once(':') {
                            if let (Ok(maj), Ok(min)) = (
                                u32::from_str_radix(maj_s, 16),
                                u32::from_str_radix(min_s, 16),
                            ) {
                                if maj == target_dev_major && min == target_dev_minor {
                                    return Ok(true);
                                }
                            }
                        }
                    }
                }
                Err(err) if is_vanished_proc_error(&err) => {}
                Err(_) => {
                    // Unreadable `/proc/<pid>/maps` (e.g. EACCES/EPERM): fail closed.
                    return Err(());
                }
            }
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacosProcFileInfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: libc::off_t,
    fi_type: i32,
    fi_guardflags: u32,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacosVnodeFdInfo {
    pfi: MacosProcFileInfo,
    pvi: libc::vnode_info,
}

#[cfg(target_os = "macos")]
const MACOS_FWRITE_FLAG: u32 = 0x2;

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacosProcListFdsOutcome {
    /// Non-negative byte count (including genuinely empty `(0, 0)`).
    Bytes(usize),
    /// Target process vanished (`ESRCH`).
    ProcessGone,
    /// Inspection failed (`ENOMEM`, `EPERM`, `EACCES`, or any other non-zero errno / negative rc).
    Failed,
}

/// Decodes the `(rc, errno)` pair returned by `proc_pidinfo(..., PROC_PIDLISTFDS, ...)` after
/// clearing `errno` to `0` immediately before the call.
///
/// Apple's `proc_pidinfo` returns `0` AND sets `errno` on errors (such as `ENOMEM`, `EPERM`,
/// or `ESRCH`), so `(0, 0)` is the ONLY empty-list result; `(0, ESRCH)` means the process
/// exited; any other non-zero `errno` fails closed.
#[cfg(target_os = "macos")]
fn decode_macos_proc_listfds_return(
    rc: libc::c_int,
    errno: Option<i32>,
) -> MacosProcListFdsOutcome {
    if rc > 0 {
        MacosProcListFdsOutcome::Bytes(rc as usize)
    } else if rc == 0 {
        match errno {
            None | Some(0) => MacosProcListFdsOutcome::Bytes(0),
            Some(libc::ESRCH) => MacosProcListFdsOutcome::ProcessGone,
            Some(_) => MacosProcListFdsOutcome::Failed,
        }
    } else {
        match errno {
            Some(libc::ESRCH) => MacosProcListFdsOutcome::ProcessGone,
            _ => MacosProcListFdsOutcome::Failed,
        }
    }
}

#[cfg(target_os = "macos")]
fn list_pid_fds_with<F>(
    initial_hint_bytes: usize,
    mut query: F,
) -> std::result::Result<Vec<libc::proc_fdinfo>, ()>
where
    F: FnMut(&mut [libc::proc_fdinfo]) -> std::result::Result<usize, Option<i32>>,
{
    const MAX_FD_BUF_ENTRIES: usize = 1 << 20;
    let fd_entry_size = std::mem::size_of::<libc::proc_fdinfo>();
    let mut cap = (initial_hint_bytes / fd_entry_size)
        .max(64)
        .saturating_add(64);
    if cap > MAX_FD_BUF_ENTRIES {
        return Err(());
    }
    for _ in 0..16 {
        let mut fds = vec![
            libc::proc_fdinfo {
                proc_fd: 0,
                proc_fdtype: 0,
            };
            cap
        ];
        match query(&mut fds) {
            Ok(actual_fds) => {
                if actual_fds < fds.len() {
                    fds.truncate(actual_fds);
                    return Ok(fds);
                }
                // Buffer completely filled — target may have more FDs than `cap`; grow and retry.
                let Some(next_cap) = cap.checked_mul(2).filter(|&n| n <= MAX_FD_BUF_ENTRIES) else {
                    return Err(());
                };
                cap = next_cap;
            }
            Err(Some(libc::ESRCH)) => return Ok(Vec::new()),
            Err(_) => return Err(()),
        }
    }
    Err(())
}

#[cfg(target_os = "macos")]
fn scan_vnode_fds_with<F>(
    fds: &[libc::proc_fdinfo],
    ignore_fd: Option<i32>,
    target_dev: u32,
    target_ino: u64,
    mut query_vnode: F,
) -> std::result::Result<bool, ()>
where
    F: FnMut(i32) -> std::result::Result<MacosVnodeFdInfo, Option<i32>>,
{
    let mut had_vnode_success = false;
    let mut had_vnode_eperm = false;
    for fd_info in fds {
        if fd_info.proc_fdtype != libc::PROX_FDTYPE_VNODE as u32 {
            continue;
        }
        if ignore_fd == Some(fd_info.proc_fd) {
            continue;
        }
        match query_vnode(fd_info.proc_fd) {
            Ok(vinfo) => {
                had_vnode_success = true;
                if (vinfo.pfi.fi_openflags & MACOS_FWRITE_FLAG) != 0
                    && vinfo.pvi.vi_stat.vst_dev == target_dev
                    && vinfo.pvi.vi_stat.vst_ino == target_ino
                {
                    return Ok(true);
                }
            }
            Err(Some(libc::EBADF | libc::ENOENT | libc::ESRCH)) => {
                // FD closed or process vanished between PROC_PIDLISTFDS and PROC_PIDFDVNODEINFO.
            }
            Err(Some(libc::EPERM)) => {
                // Track `EPERM` separately: on macOS XNU, `mac_vnode_check_stat` returns `EPERM`
                // on SIP/TCC-protected vnodes of system agents (e.g. UserEventAgent/lsd) even
                // when `proc_security_policy` allows inspecting that process's other vnode FDs.
                // A vnode our own process cannot `stat()` cannot be our already-opened target,
                // whereas a process where ZERO vnode FDs succeed is a process-wide denial and
                // fails closed below.
                had_vnode_eperm = true;
            }
            Err(_) => {
                // Any other inspection failure (e.g. EACCES, EIO, ENOMEM, EINVAL, or rc<=0
                // without a benign vanished-FD errno): fail closed.
                return Err(());
            }
        }
    }
    if had_vnode_eperm && !had_vnode_success {
        return Err(());
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
fn inode_has_open_writer(
    target_dev: libc::dev_t,
    target_ino: libc::ino_t,
    ignore_self_fd: RawFd,
    check_shared_mmaps: bool,
) -> std::result::Result<bool, ()> {
    #[cfg(test)]
    if INJECT_WRITER_INSPECTION_FAILURE.with(std::cell::Cell::get) {
        return Err(());
    }
    const PROC_UID_ONLY: u32 = 4;
    const PROC_PIDFDVNODEINFO: libc::c_int = 1;
    const PROC_PIDREGIONINFO: libc::c_int = 7;
    const PROC_PIDREGIONPATHINFO: libc::c_int = 8;
    const VM_PROT_WRITE: u32 = 0x2;
    const SM_COW: u32 = 1;
    const SM_EMPTY: u32 = 3;

    let uid = unsafe { libc::geteuid() };
    let nbytes = unsafe { libc::proc_listpids(PROC_UID_ONLY, uid, std::ptr::null_mut(), 0) };
    if nbytes <= 0 {
        return Err(());
    }
    let cap = (nbytes as usize / std::mem::size_of::<libc::pid_t>()) + 64;
    let mut pids = vec![0 as libc::pid_t; cap];
    let actual_bytes = unsafe {
        libc::proc_listpids(
            PROC_UID_ONLY,
            uid,
            pids.as_mut_ptr().cast(),
            (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int,
        )
    };
    if actual_bytes <= 0 {
        return Err(());
    }
    let count = actual_bytes as usize / std::mem::size_of::<libc::pid_t>();
    let self_pid = std::process::id() as libc::pid_t;
    let fd_entry_size = std::mem::size_of::<libc::proc_fdinfo>();

    for &pid in &pids[..count] {
        if pid <= 0 {
            continue;
        }
        clear_errno();
        let fd_bytes_rc =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        let sizing_errno = std::io::Error::last_os_error().raw_os_error();
        let fd_bytes = match decode_macos_proc_listfds_return(fd_bytes_rc, sizing_errno) {
            MacosProcListFdsOutcome::Bytes(n) => n,
            MacosProcListFdsOutcome::ProcessGone => continue,
            MacosProcListFdsOutcome::Failed => return Err(()),
        };
        if fd_bytes > 0 {
            let fds = list_pid_fds_with(fd_bytes, |buf| {
                clear_errno();
                let actual_fd_bytes = unsafe {
                    libc::proc_pidinfo(
                        pid,
                        libc::PROC_PIDLISTFDS,
                        0,
                        buf.as_mut_ptr().cast(),
                        std::mem::size_of_val(buf) as libc::c_int,
                    )
                };
                let err = std::io::Error::last_os_error().raw_os_error();
                match decode_macos_proc_listfds_return(actual_fd_bytes, err) {
                    MacosProcListFdsOutcome::Bytes(n) => Ok(n / fd_entry_size),
                    MacosProcListFdsOutcome::ProcessGone => Err(Some(libc::ESRCH)),
                    MacosProcListFdsOutcome::Failed => Err(err.or(Some(libc::EIO))),
                }
            })?;

            let ignore_fd = (pid == self_pid).then_some(ignore_self_fd);
            if scan_vnode_fds_with(&fds, ignore_fd, target_dev as u32, target_ino, |proc_fd| {
                let mut vinfo: MacosVnodeFdInfo = unsafe { std::mem::zeroed() };
                clear_errno();
                let rc = unsafe {
                    libc::proc_pidfdinfo(
                        pid,
                        proc_fd,
                        PROC_PIDFDVNODEINFO,
                        (&mut vinfo as *mut MacosVnodeFdInfo).cast(),
                        std::mem::size_of::<MacosVnodeFdInfo>() as libc::c_int,
                    )
                };
                if rc > 0 {
                    Ok(vinfo)
                } else {
                    Err(std::io::Error::last_os_error().raw_os_error())
                }
            })? {
                return Ok(true);
            }
        }

        // Also detect writable shared memory mappings (`MAP_SHARED | PROT_WRITE`) whose
        // underlying file descriptor was already closed (`close(fd)` after `mmap()`).
        if check_shared_mmaps {
            #[repr(C)]
            struct MacosProcRegionInfo {
                pri_protection: u32,
                pri_max_protection: u32,
                pri_inheritance: u32,
                pri_flags: u32,
                pri_offset: u64,
                pri_behavior: u32,
                pri_user_wired_count: u32,
                pri_user_tag: u32,
                pri_pages_resident: u32,
                pri_pages_shared_now_private: u32,
                pri_pages_swapped_out: u32,
                pri_pages_dirtied: u32,
                pri_ref_count: u32,
                pri_shadow_depth: u32,
                pri_share_mode: u32,
                pri_private_pages_resident: u32,
                pri_shared_pages_resident: u32,
                pri_obj_id: u32,
                pri_depth: u32,
                pri_address: u64,
                pri_size: u64,
            }
            #[repr(C)]
            struct MacosVnodeInfoPath {
                vip_vi: libc::vnode_info,
                vip_path: [libc::c_char; 1024],
            }
            #[repr(C)]
            struct MacosProcRegionWithPathInfo {
                prp_prinfo: MacosProcRegionInfo,
                prp_vip: MacosVnodeInfoPath,
            }
            const _: () = assert!(std::mem::size_of::<MacosProcRegionInfo>() == 96);
            const _: () = assert!(std::mem::size_of::<MacosVnodeInfoPath>() == 1176);
            const _: () = assert!(std::mem::size_of::<MacosProcRegionWithPathInfo>() == 1272);

            let mut region_scan_ok = false;
            for _attempt in 0..3 {
                let mut addr: u64 = 0;
                let mut need_retry = false;
                loop {
                    let mut ri: MacosProcRegionInfo = unsafe { std::mem::zeroed() };
                    clear_errno();
                    let rc = unsafe {
                        libc::proc_pidinfo(
                            pid,
                            PROC_PIDREGIONINFO,
                            addr,
                            (&mut ri as *mut MacosProcRegionInfo).cast(),
                            std::mem::size_of::<MacosProcRegionInfo>() as libc::c_int,
                        )
                    };
                    if rc <= 0 {
                        let err = std::io::Error::last_os_error().raw_os_error();
                        if matches!(err, Some(libc::EPERM) | Some(libc::EACCES)) {
                            return Err(());
                        }
                        break;
                    }
                    if (ri.pri_max_protection & VM_PROT_WRITE) != 0
                        && ri.pri_share_mode != SM_COW
                        && ri.pri_share_mode != SM_EMPTY
                        && ri.pri_obj_id != 0
                    {
                        let mut rpi: MacosProcRegionWithPathInfo = unsafe { std::mem::zeroed() };
                        clear_errno();
                        let prc = unsafe {
                            libc::proc_pidinfo(
                                pid,
                                PROC_PIDREGIONPATHINFO,
                                ri.pri_address,
                                (&mut rpi as *mut MacosProcRegionWithPathInfo).cast(),
                                std::mem::size_of::<MacosProcRegionWithPathInfo>() as libc::c_int,
                            )
                        };
                        if prc <= 0 {
                            let err = std::io::Error::last_os_error().raw_os_error();
                            if err == Some(libc::ESRCH) {
                                break;
                            }
                            if matches!(err, Some(libc::EPERM) | Some(libc::EACCES)) {
                                return Err(());
                            }
                            // A concurrent `munmap`/`execve` between `PROC_PIDREGIONINFO` and
                            // `PROC_PIDREGIONPATHINFO` can return `EINVAL`/0 transiently;
                            // restart this PID's region scan before failing closed.
                            need_retry = true;
                            break;
                        }
                        if rpi.prp_vip.vip_vi.vi_stat.vst_dev == target_dev as u32
                            && rpi.prp_vip.vip_vi.vi_stat.vst_ino == target_ino
                        {
                            return Ok(true);
                        }
                    }
                    let next = ri.pri_address.saturating_add(ri.pri_size);
                    if next <= addr {
                        break;
                    }
                    addr = next;
                }
                if !need_retry {
                    region_scan_ok = true;
                    break;
                }
            }
            if !region_scan_ok {
                // Region-to-vnode resolution remained inconclusive across retries: fail closed
                // so unlink safety is never assumed when a writable shared mapping cannot be resolved.
                return Err(());
            }
        }
    }
    Ok(false)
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
    #[cfg(all(test, target_os = "macos"))]
    if INJECT_POST_PUBLISH_SYNC_FAILURE.with(std::cell::Cell::get) {
        return Err(FolderGrantError::PublishedSyncUncertain(format!(
            "mutation published before {label} fsync failed: injected post-publish fsync failure"
        )));
    }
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

#[cfg(all(test, target_os = "linux"))]
mod linux_writer_scan_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn linux_proc_writer_scan_fails_closed_on_unreadable_maps_and_fd() {
        // When running as root (uid 0), chmod 0o000 is bypassed by CAP_DAC_OVERRIDE;
        // on non-root Linux hosts, verify genuine EACCES causes fail-closed Err(()).
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let fake_proc =
            std::env::temp_dir().join(format!("chariox-fake-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&fake_proc);
        let pid_dir = fake_proc.join("424242");
        let fd_dir = pid_dir.join("fd");
        let maps_file = pid_dir.join("maps");
        std::fs::create_dir_all(&fd_dir).unwrap();
        std::fs::write(&maps_file, "").unwrap();

        // Readable empty proc entry -> Ok(false).
        assert_eq!(
            inode_has_open_writer_in_proc_root(&fake_proc, 1, 2, -1, true),
            Ok(false)
        );

        // Unreadable maps (EACCES) -> must fail closed with Err(()).
        std::fs::set_permissions(&maps_file, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            inode_has_open_writer_in_proc_root(&fake_proc, 1, 2, -1, true),
            Err(())
        );
        std::fs::set_permissions(&maps_file, std::fs::Permissions::from_mode(0o600)).unwrap();

        // Unreadable fd dir (EACCES) -> must fail closed with Err(()).
        std::fs::set_permissions(&fd_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            inode_has_open_writer_in_proc_root(&fake_proc, 1, 2, -1, true),
            Err(())
        );
        std::fs::set_permissions(&fd_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        // Vanished fd/maps (ENOENT) -> process exited -> Ok(false).
        std::fs::remove_dir_all(&fd_dir).unwrap();
        std::fs::remove_file(&maps_file).unwrap();
        assert_eq!(
            inode_has_open_writer_in_proc_root(&fake_proc, 1, 2, -1, true),
            Ok(false)
        );

        // Temporarily read-only shared mapping (`r--s` from `MAP_SHARED` + `mprotect(PROT_READ)`)
        // with closed FD MUST be detected as `Ok(true)` (not missed by requiring `w`), whereas
        // private read-only mapping (`r--p`) returns `Ok(false)`.
        let target_dev = libc::makedev(8, 1);
        let target_ino = 987654u64;
        std::fs::create_dir_all(&fd_dir).unwrap();
        std::fs::write(
            &maps_file,
            format!("7f0000000000-7f0000001000 r--p 00000000 08:01 {target_ino} /tmp/doc.md\n"),
        )
        .unwrap();
        assert_eq!(
            inode_has_open_writer_in_proc_root(&fake_proc, target_dev, target_ino, -1, true),
            Ok(false)
        );
        std::fs::write(
            &maps_file,
            format!("7f0000000000-7f0000001000 r--s 00000000 08:01 {target_ino} /tmp/doc.md\n"),
        )
        .unwrap();
        assert_eq!(
            inode_has_open_writer_in_proc_root(&fake_proc, target_dev, target_ino, -1, true),
            Ok(true)
        );

        let _ = std::fs::remove_dir_all(&fake_proc);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_writer_scan_tests {
    use super::*;

    #[test]
    fn macos_list_pid_fds_grows_past_4104_without_truncating_and_fails_closed_on_overflow() {
        let fd_entry_size = std::mem::size_of::<libc::proc_fdinfo>();
        let total_entries = 5000usize;
        let mut attempts = 0usize;
        // Start with a tiny initial hint (100 entries) while the target actually has 5000 FDs
        // (well above the old 4104 cap). Helper MUST grow until the entire 5000-entry list fits.
        let listed = list_pid_fds_with(100 * fd_entry_size, |buf| {
            attempts += 1;
            let n = buf.len().min(total_entries);
            for (i, slot) in buf[..n].iter_mut().enumerate() {
                slot.proc_fd = i as i32;
                slot.proc_fdtype = libc::PROX_FDTYPE_VNODE as u32;
            }
            Ok(n)
        })
        .expect("dynamic buffer growth must return full 5000-entry FD list");
        assert!(attempts > 1, "must have grown and re-queried");
        assert_eq!(listed.len(), total_entries);
        assert_eq!(listed.last().unwrap().proc_fd, (total_entries - 1) as i32);

        // If every query fills the buffer even at maximum cap, must fail closed (`Err(())`).
        let overflow = list_pid_fds_with(100 * fd_entry_size, |buf| Ok(buf.len()));
        assert!(overflow.is_err());
    }

    #[test]
    fn macos_vnode_fd_scan_fails_closed_on_unexpected_errors_and_process_wide_eperm() {
        let fds = vec![
            libc::proc_fdinfo {
                proc_fd: 10,
                proc_fdtype: libc::PROX_FDTYPE_VNODE as u32,
            },
            libc::proc_fdinfo {
                proc_fd: 11,
                proc_fdtype: libc::PROX_FDTYPE_VNODE as u32,
            },
        ];

        // 1. Benign vanished-FD errors (`EBADF`, `ENOENT`, `ESRCH`) do not fail closed.
        assert_eq!(
            scan_vnode_fds_with(&fds, None, 1, 2, |fd| {
                if fd == 10 {
                    Err(Some(libc::EBADF))
                } else {
                    Err(Some(libc::ENOENT))
                }
            }),
            Ok(false)
        );

        // 2. Unexpected per-FD error (`EACCES`, `EIO`, `EINVAL`, or errno=None) fails closed.
        for err in [
            Some(libc::EACCES),
            Some(libc::EIO),
            Some(libc::EINVAL),
            None,
        ] {
            assert_eq!(
                scan_vnode_fds_with(&fds, None, 1, 2, |_| Err(err)),
                Err(()),
                "unexpected FD inspection error {err:?} must fail closed"
            );
        }

        // 3. Process-wide `EPERM` (zero vnode FDs succeeded) fails closed.
        assert_eq!(
            scan_vnode_fds_with(&fds, None, 1, 2, |_| Err(Some(libc::EPERM))),
            Err(()),
            "process-wide EPERM with zero readable vnode FDs must fail closed"
        );

        // 4. Single SIP/TCC-protected vnode `EPERM` alongside a readable vnode FD on the same
        //    process proves process-level inspection succeeded and does not false-positive.
        assert_eq!(
            scan_vnode_fds_with(&fds, None, 1, 2, |fd| {
                if fd == 10 {
                    let mut ok_non_match: MacosVnodeFdInfo = unsafe { std::mem::zeroed() };
                    ok_non_match.pvi.vi_stat.vst_dev = 99;
                    ok_non_match.pvi.vi_stat.vst_ino = 999;
                    Ok(ok_non_match)
                } else {
                    Err(Some(libc::EPERM))
                }
            }),
            Ok(false)
        );
    }

    #[test]
    fn macos_decode_proc_listfds_return_distinguishes_empty_esrch_and_failures() {
        // (0, 0) => genuinely empty FD list.
        assert_eq!(
            decode_macos_proc_listfds_return(0, Some(0)),
            MacosProcListFdsOutcome::Bytes(0)
        );
        assert_eq!(
            decode_macos_proc_listfds_return(0, None),
            MacosProcListFdsOutcome::Bytes(0)
        );
        // (0, ESRCH) => vanished process.
        assert_eq!(
            decode_macos_proc_listfds_return(0, Some(libc::ESRCH)),
            MacosProcListFdsOutcome::ProcessGone
        );
        // (0, ENOMEM) and (0, EPERM) => fail closed!
        assert_eq!(
            decode_macos_proc_listfds_return(0, Some(libc::ENOMEM)),
            MacosProcListFdsOutcome::Failed
        );
        assert_eq!(
            decode_macos_proc_listfds_return(0, Some(libc::EPERM)),
            MacosProcListFdsOutcome::Failed
        );
        // Positive byte count succeeds; negative return fails closed (except ESRCH).
        assert_eq!(
            decode_macos_proc_listfds_return(128, Some(0)),
            MacosProcListFdsOutcome::Bytes(128)
        );
        assert_eq!(
            decode_macos_proc_listfds_return(-1, Some(libc::EACCES)),
            MacosProcListFdsOutcome::Failed
        );

        // Verify `list_pid_fds_with` wired through the exact production decoder fails closed
        // on `(0, ENOMEM)` and `(0, EPERM)` while treating `(0, 0)` and `(0, ESRCH)` as empty.
        let fd_entry_size = std::mem::size_of::<libc::proc_fdinfo>();
        for (rc, err, expect_ok) in [
            (0, Some(0), true),
            (0, Some(libc::ESRCH), true),
            (0, Some(libc::ENOMEM), false),
            (0, Some(libc::EPERM), false),
        ] {
            let res = list_pid_fds_with(
                fd_entry_size,
                |_buf| match decode_macos_proc_listfds_return(rc, err) {
                    MacosProcListFdsOutcome::Bytes(n) => Ok(n / fd_entry_size),
                    MacosProcListFdsOutcome::ProcessGone => Err(Some(libc::ESRCH)),
                    MacosProcListFdsOutcome::Failed => Err(err.or(Some(libc::EIO))),
                },
            );
            assert_eq!(
                res.is_ok(),
                expect_ok,
                "list_pid_fds_with for rc={rc}, errno={err:?} had unexpected outcome"
            );
        }
    }
}
