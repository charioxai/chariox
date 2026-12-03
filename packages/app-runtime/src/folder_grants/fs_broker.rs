use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

use rand::RngCore;
use serde::{Deserialize, Serialize};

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
        let (parent_parts, leaf) = parse_file_components(rel_path)?;
        let parent_fd = self.open_or_create_subdir(&parent_parts)?;
        write_file_at(parent_fd.as_raw_fd(), &leaf, bytes, before_publish)
    }

    /// Unlinks a regular file at `rel_path` strictly through the held parent descriptor.
    pub fn remove_file(&self, rel_path: &str) -> Result<()> {
        let (parent_parts, leaf) = parse_file_components(rel_path)?;
        let parent_fd = self.open_subdir(&parent_parts)?;
        let leaf_c = cstring_name(&leaf)?;
        let stat = fstatat_nofollow(parent_fd.as_raw_fd(), &leaf_c)?;
        if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(FolderGrantError::UnsafeEntry(
                "only regular files may be removed through folder broker".to_string(),
            ));
        }
        if unsafe { libc::unlinkat(parent_fd.as_raw_fd(), leaf_c.as_ptr(), 0) } != 0 {
            return Err(map_errno(std::io::Error::last_os_error()));
        }
        fsync_fd(parent_fd.as_raw_fd())?;
        Ok(())
    }

    fn open_subdir(&self, parts: &[String]) -> Result<OwnedFd> {
        let mut current = dup_cloexec(self.fd.as_raw_fd())?;
        for part in parts {
            let name = cstring_name(part)?;
            current = open_dir_at(current.as_raw_fd(), &name)?;
        }
        Ok(current)
    }

    fn open_or_create_subdir(&self, parts: &[String]) -> Result<OwnedFd> {
        let mut current = dup_cloexec(self.fd.as_raw_fd())?;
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
                    }
                    fsync_fd(current.as_raw_fd())?;
                    current = open_dir_at(current.as_raw_fd(), &name)?;
                }
                Err(err) => return Err(err),
            }
        }
        Ok(current)
    }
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
    if !record.stable_identity.is_empty() && actual.stable_identity != record.stable_identity {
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

fn write_file_at<F>(parent_fd: RawFd, leaf: &str, bytes: &[u8], before_publish: F) -> Result<()>
where
    F: FnOnce() -> Result<()>,
{
    let leaf_c = cstring_name(leaf)?;
    match fstatat_nofollow(parent_fd, &leaf_c) {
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
        }
        Err(FolderGrantError::FileNotFound) => {}
        Err(err) => return Err(err),
    }

    let tmp_name = temp_stage_name();
    let tmp_c = cstring_name(&tmp_name)?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(parent_fd, tmp_c.as_ptr(), flags, 0o600 as libc::c_uint) };
    if raw < 0 {
        return Err(map_open_nofollow_errno(std::io::Error::last_os_error()));
    }
    let tmp_fd = unsafe { OwnedFd::from_raw_fd(raw) };

    let mut cleanup_needed = true;
    let stage_result = (|| -> Result<()> {
        let mut file = File::from(tmp_fd);
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // Fence grant status & root identity strictly before renameat publication.
        before_publish()?;
        if unsafe { libc::renameat(parent_fd, tmp_c.as_ptr(), parent_fd, leaf_c.as_ptr()) } != 0 {
            return Err(map_errno(std::io::Error::last_os_error()));
        }
        cleanup_needed = false;
        fsync_fd(parent_fd)?;
        Ok(())
    })();

    if cleanup_needed {
        unsafe {
            libc::unlinkat(parent_fd, tmp_c.as_ptr(), 0);
        }
    }
    stage_result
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
