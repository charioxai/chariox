// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Descriptor-relative developer file I/O. Resolves ancestor symlinks of
//! caller-named roots once, then never follows the named target or any
//! descendant, and rejects special/hard-linked files. No package entry is
//! extracted here.

use std::{
    borrow::Cow,
    ffi::{CStr, CString, OsStr},
    fmt,
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path, PathBuf},
};

use crate::{ErrorCode, PackageError, Result};
use rand::{rngs::OsRng, RngCore};

pub(crate) fn errno_reason(code: i32) -> Cow<'static, str> {
    match code {
        libc::ENOENT => Cow::Borrowed("not found"),
        libc::EACCES | libc::EPERM => Cow::Borrowed("no permission"),
        libc::EEXIST => Cow::Borrowed("already exists"),
        libc::ENOSPC | libc::EDQUOT => Cow::Borrowed("disk full"),
        libc::EROFS => Cow::Borrowed("read-only filesystem"),
        libc::EISDIR => Cow::Borrowed("is a directory"),
        libc::ENOTDIR => Cow::Borrowed("not a directory"),
        libc::ENAMETOOLONG => Cow::Borrowed("path is too long"),
        libc::EMFILE | libc::ENFILE => Cow::Borrowed("too many open files"),
        libc::EBUSY => Cow::Borrowed("file or directory is busy"),
        libc::EXDEV => Cow::Borrowed("different filesystems"),
        libc::EIO => Cow::Borrowed("input/output error"),
        _ => Cow::Owned(std::io::Error::from_raw_os_error(code).to_string()),
    }
}

fn io_reason(error: &std::io::Error) -> Cow<'static, str> {
    if let Some(code) = error.raw_os_error() {
        return errno_reason(code);
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => Cow::Borrowed("not found"),
        std::io::ErrorKind::PermissionDenied => Cow::Borrowed("no permission"),
        std::io::ErrorKind::AlreadyExists => Cow::Borrowed("already exists"),
        _ => Cow::Owned(error.to_string()),
    }
}

pub(crate) fn io_error(action: &str, path: &Path, reason: impl fmt::Display) -> PackageError {
    PackageError::new(
        ErrorCode::Io,
        format!("could not {action} '{}': {reason}", path.display()),
    )
}

fn errno_io_error(action: &str, path: &Path, code: i32) -> PackageError {
    io_error(action, path, errno_reason(code))
}

pub(crate) fn std_io_error(action: &str, path: &Path, error: std::io::Error) -> PackageError {
    io_error(action, path, io_reason(&error))
}

fn invalid_path() -> PackageError {
    PackageError::new(
        ErrorCode::InvalidPath,
        "path must not contain links, parent components, or special files",
    )
}

fn open_error(action: &str, path: &Path, code: i32) -> PackageError {
    if matches!(code, libc::ELOOP | libc::ENOTDIR) {
        invalid_path()
    } else {
        errno_io_error(action, path, code)
    }
}

fn canonicalize_error(action: &str, path: &Path, error: std::io::Error) -> PackageError {
    if matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
        invalid_path()
    } else {
        std_io_error(action, path, error)
    }
}

fn name(value: &OsStr) -> Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| invalid_path())
}

pub(crate) struct Directory {
    file: File,
    path: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity {
    pub device: u64,
    pub inode: u64,
}

pub(crate) fn identity(file: &File, path: &Path) -> Result<Identity> {
    let metadata = file
        .metadata()
        .map_err(|error| std_io_error("inspect", path, error))?;
    Ok(Identity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

impl Directory {
    pub(crate) fn join_cstr(&self, name: &CStr) -> PathBuf {
        let child = OsStr::from_bytes(name.to_bytes());
        if self.path.as_os_str().is_empty() || self.path == Path::new(".") {
            PathBuf::from(child)
        } else {
            self.path.join(child)
        }
    }

    fn require_owned_output(&self) -> Result<()> {
        let metadata = self
            .file
            .metadata()
            .map_err(|error| std_io_error("inspect", &self.path, error))?;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            return Err(PackageError::new(ErrorCode::InvalidPath, "output directory must be owned by the current user and not writable by group or others"));
        }
        Ok(())
    }

    pub(crate) fn require_private(&self) -> Result<()> {
        let metadata = self
            .file
            .metadata()
            .map_err(|error| std_io_error("inspect", &self.path, error))?;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            return Err(PackageError::new(
                ErrorCode::InvalidDeveloperKey,
                "signing key directory must be owned by the current user and private (0700)",
            ));
        }
        Ok(())
    }

    pub(crate) fn open(path: &Path) -> Result<Self> {
        Self::open_for(path, "open", path)
    }

    fn open_for(path: &Path, action: &str, report_path: &Path) -> Result<Self> {
        for component in path.components() {
            match component {
                Component::RootDir | Component::CurDir | Component::Normal(_) => {}
                _ => return Err(invalid_path()),
            }
        }
        let Some(leaf) = path.file_name() else {
            return Self::open_strict(path, action, report_path, path);
        };
        let ancestor = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        // Resolve ancestor symlinks (such as macOS `/var -> /private/var`) once,
        // then walk the canonical ancestor and the named leaf with O_NOFOLLOW so
        // symlinked bundles, key directories, and bundle entries stay refused.
        let real_ancestor = std::fs::canonicalize(ancestor)
            .map_err(|error| canonicalize_error(action, report_path, error))?;
        let directory = Self::open_strict(&real_ancestor, action, report_path, ancestor)?;
        directory.child_for(&name(leaf)?, action, report_path, path)
    }

    fn open_strict(
        path: &Path,
        action: &str,
        report_path: &Path,
        display_path: &Path,
    ) -> Result<Self> {
        let start = if path.is_absolute() { c"/" } else { c"." };
        let fd = unsafe {
            libc::open(
                start.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(errno_io_error(action, report_path, errno()));
        }
        let mut directory = Self {
            file: unsafe { File::from_raw_fd(fd) },
            path: PathBuf::from(if path.is_absolute() { "/" } else { "." }),
        };
        for component in path.components() {
            match component {
                Component::RootDir | Component::CurDir => {}
                Component::Normal(value) => {
                    directory =
                        directory.child_for(&name(value)?, action, report_path, display_path)?;
                }
                _ => return Err(invalid_path()),
            }
        }
        directory.path = display_path.to_path_buf();
        Ok(directory)
    }

    fn child_for(
        &self,
        name: &CStr,
        action: &str,
        report_path: &Path,
        display_path: &Path,
    ) -> Result<Self> {
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(open_error(action, report_path, errno()));
        }
        Ok(Self {
            file: unsafe { File::from_raw_fd(fd) },
            path: display_path.to_path_buf(),
        })
    }

    pub(crate) fn names(&self, maximum: usize) -> Result<Vec<CString>> {
        // openat(".") creates a distinct directory offset; fdopendir owns it.
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                c".".as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY,
            )
        };
        if fd < 0 {
            return Err(errno_io_error("read", &self.path, errno()));
        }
        let stream = unsafe { libc::fdopendir(fd) };
        if stream.is_null() {
            let err = errno();
            unsafe {
                libc::close(fd);
            }
            return Err(errno_io_error("read", &self.path, err));
        }
        struct Stream(*mut libc::DIR);
        impl Drop for Stream {
            fn drop(&mut self) {
                unsafe {
                    libc::closedir(self.0);
                }
            }
        }
        let stream = Stream(stream);
        let mut names = Vec::new();
        loop {
            // POSIX distinguishes EOF from readdir failure through errno.
            set_errno(0);
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                let err = errno();
                if err != 0 {
                    return Err(errno_io_error("read", &self.path, err));
                }
                break;
            }
            let item = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            if item.to_bytes() == b"." || item.to_bytes() == b".." {
                continue;
            }
            if names.len() >= maximum {
                return Err(PackageError::new(
                    ErrorCode::ArchiveLimit,
                    "bundle directory exceeds entry limit",
                ));
            }
            names.push(item.to_owned());
        }
        names.sort();
        Ok(names)
    }

    pub(crate) fn entry(&self, name: &CStr) -> Result<Entry> {
        let entry_path = self.join_cstr(name);
        self.entry_for(name, "open", &entry_path)
    }

    fn entry_for(&self, name: &CStr, action: &str, report_path: &Path) -> Result<Entry> {
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(open_error(action, report_path, errno()));
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let metadata = file
            .metadata()
            .map_err(|error| std_io_error("inspect", report_path, error))?;
        if metadata.is_dir() {
            Ok(Entry::Directory(Self {
                file,
                path: report_path.to_path_buf(),
            }))
        } else if metadata.is_file() && metadata.nlink() == 1 {
            Ok(Entry::File(file))
        } else {
            Err(invalid_path())
        }
    }

    pub(crate) fn create(&self, name: &CStr, report_path: &Path) -> Result<File> {
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(errno_io_error("write", report_path, errno()));
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub(crate) fn remove(&self, name: &CStr) -> bool {
        unsafe { libc::unlinkat(self.file.as_raw_fd(), name.as_ptr(), 0) == 0 }
    }

    pub(crate) fn sync(&self) -> Result<()> {
        self.file
            .sync_all()
            .map_err(|error| std_io_error("sync", &self.path, error))
    }
}

#[cfg(target_os = "linux")]
fn errno() -> i32 {
    unsafe { *libc::__errno_location() }
}
#[cfg(target_os = "linux")]
fn set_errno(value: i32) {
    unsafe {
        *libc::__errno_location() = value;
    }
}
#[cfg(target_os = "macos")]
fn errno() -> i32 {
    unsafe { *libc::__error() }
}
#[cfg(target_os = "macos")]
fn set_errno(value: i32) {
    unsafe {
        *libc::__error() = value;
    }
}

pub(crate) enum Entry {
    Directory(Directory),
    File(File),
}

fn parent_for(path: &Path, action: &str) -> Result<(Directory, CString)> {
    let filename = path.file_name().ok_or_else(invalid_path)?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let directory = Directory::open_for(parent, action, path)?;
    Ok((directory, name(filename)?))
}

pub(crate) fn read(path: &Path, maximum: usize, private: bool) -> Result<Vec<u8>> {
    let (_, file) = open_file(path, private)?;
    read_open(file, path, maximum)
}

pub(crate) fn open_file(path: &Path, private: bool) -> Result<(Directory, File)> {
    let (directory, name) = parent_for(path, "read")?;
    let Entry::File(file) = directory.entry_for(&name, "read", path)? else {
        return Err(invalid_path());
    };
    if private {
        directory.require_private()?;
        let metadata = file
            .metadata()
            .map_err(|error| std_io_error("inspect", path, error))?;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            return Err(PackageError::new(
                ErrorCode::InvalidDeveloperKey,
                "private signing key must be owned by the current user with mode 0600",
            ));
        }
    }
    Ok((directory, file))
}

pub(crate) fn read_open(mut file: File, path: &Path, maximum: usize) -> Result<Vec<u8>> {
    let before = file
        .metadata()
        .map_err(|error| std_io_error("read", path, error))?;
    if before.len() > maximum as u64 {
        return Err(PackageError::new(
            ErrorCode::ArchiveLimit,
            "input exceeds byte limit",
        ));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(maximum as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| std_io_error("read", path, error))?;
    let after = file
        .metadata()
        .map_err(|error| std_io_error("read", path, error))?;
    if bytes.len() > maximum
        || before.len() != after.len()
        || before.mtime() != after.mtime()
        || before.mtime_nsec() != after.mtime_nsec()
        || bytes.len() as u64 != after.len()
    {
        return Err(io_error(
            "read",
            path,
            "file changed while reading or exceeded byte limit",
        ));
    }
    Ok(bytes)
}

pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    Destination::open(path, false)?.prepare(bytes)?.publish()
}

pub(crate) struct Destination {
    pub directory: Directory,
    name: CString,
    path: PathBuf,
}

impl Destination {
    pub(crate) fn open(path: &Path, private: bool) -> Result<Self> {
        let (directory, name) = parent_for(path, "write")?;
        directory.require_owned_output()?;
        if private {
            directory.require_private()?;
        }
        Ok(Self {
            directory,
            name,
            path: path.to_path_buf(),
        })
    }

    pub(crate) fn prepare(self, bytes: &[u8]) -> Result<PreparedFile> {
        let Self {
            directory,
            name,
            path,
        } = self;
        let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
        let stat_result = unsafe {
            libc::fstatat(
                directory.file.as_raw_fd(),
                name.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if stat_result == 0 {
            return Err(io_error("write", &path, "already exists"));
        }
        let stat_err = errno();
        if stat_err != libc::ENOENT {
            return Err(errno_io_error("write", &path, stat_err));
        }
        let mut nonce = [0u8; 16];
        OsRng
            .try_fill_bytes(&mut nonce)
            .map_err(|_| io_error("write", &path, "random number generator failed"))?;
        let temporary = CString::new(format!(".cxapp-write-{:032x}", u128::from_le_bytes(nonce)))
            .expect("hex filename has no NUL");
        let file = directory.create(&temporary, &path)?;
        let mut pending = PreparedFile {
            directory,
            name,
            path,
            temporary,
            temporary_exists: true,
            file,
        };
        if unsafe { libc::fchmod(pending.file.as_raw_fd(), 0o600) } != 0 {
            return Err(errno_io_error("write", &pending.path, errno()));
        }
        pending
            .file
            .write_all(bytes)
            .and_then(|()| pending.file.sync_all())
            .map_err(|error| std_io_error("write", &pending.path, error))?;
        Ok(pending)
    }
}

/// A synced private temporary inode, atomically renamed without replacement.
/// The inode stays single-linked across a crash. Held FDs and identity checks
/// prevent cleanup/publication of a different temporary-name occupant.
pub(crate) struct PreparedFile {
    directory: Directory,
    name: CString,
    path: PathBuf,
    temporary: CString,
    temporary_exists: bool,
    file: File,
}

impl PreparedFile {
    pub(crate) fn new(path: &Path, bytes: &[u8], private: bool) -> Result<Self> {
        Destination::open(path, private)?.prepare(bytes)
    }

    pub(crate) fn same_destination(&self, other: &Self) -> Result<bool> {
        let first = self
            .directory
            .file
            .metadata()
            .map_err(|error| std_io_error("inspect", &self.path, error))?;
        let second = other
            .directory
            .file
            .metadata()
            .map_err(|error| std_io_error("inspect", &other.path, error))?;
        Ok(first.dev() == second.dev() && first.ino() == second.ino() && self.name == other.name)
    }

    pub(crate) fn publish(mut self) -> Result<()> {
        if !self.matches_temporary() {
            return Err(io_error(
                "write",
                &self.path,
                "temporary file changed before publication",
            ));
        }
        let fd = self.directory.file.as_raw_fd();
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::renameat2(
                fd,
                self.temporary.as_ptr(),
                fd,
                self.name.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(target_os = "macos")]
        let result = unsafe {
            libc::renameatx_np(
                fd,
                self.temporary.as_ptr(),
                fd,
                self.name.as_ptr(),
                libc::RENAME_EXCL,
            )
        };
        if result != 0 {
            return Err(errno_io_error("write", &self.path, errno()));
        }
        self.temporary_exists = false;
        self.directory.sync()
    }

    // MP-11: keep native stat IDs normalized to the stored u64 identity.
    // Darwin dev_t differs from Linux; the existing casts are no-ops on b3.
    #[allow(clippy::unnecessary_cast)]
    fn matches_temporary(&self) -> bool {
        let mut current = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe {
            libc::fstatat(
                self.directory.file.as_raw_fd(),
                self.temporary.as_ptr(),
                current.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return false;
        }
        let current = unsafe { current.assume_init() };
        let Ok(expected) = identity(&self.file, &self.path) else {
            return false;
        };
        current.st_dev as u64 == expected.device
            && current.st_ino as u64 == expected.inode
            && current.st_mode & libc::S_IFMT == libc::S_IFREG
    }
}

impl Drop for PreparedFile {
    fn drop(&mut self) {
        if self.temporary_exists && self.matches_temporary() {
            self.directory.remove(&self.temporary);
        }
    }
}

pub(crate) fn outside_bundle(bundle: &Directory, directory: &Directory) -> Result<()> {
    let bundle_identity = identity(&bundle.file, &bundle.path)?;
    let mut current = directory.child_for(c".", "open", &directory.path, &directory.path)?;
    // Compare directory identities rather than path strings: macOS case aliases
    // must not let a private key or output appear inside its own input bundle.
    loop {
        let current_identity = identity(&current.file, &current.path)?;
        if current_identity == bundle_identity {
            return Err(PackageError::new(
                ErrorCode::InvalidPath,
                "signing keys and package outputs must be outside the build bundle",
            ));
        }
        let parent_path = current
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| current.path.join(".."));
        let ancestor = current.child_for(c"..", "open", &parent_path, &parent_path)?;
        if identity(&ancestor.file, &ancestor.path)? == current_identity {
            break;
        }
        current = ancestor;
    }
    Ok(())
}

/// Writes a fixed, bounded source scaffold beneath a newly created directory.
/// Every descendant is reached through held descriptors. Existing destinations
/// are never opened for writing or adopted, even when they are empty.
pub(crate) fn create_source_tree(
    destination: &Path,
    files: &std::collections::BTreeMap<&str, Vec<u8>>,
) -> Result<()> {
    let (parent, leaf) = parent_for(destination, "create")?;
    parent.require_owned_output()?;
    if unsafe { libc::mkdirat(parent.file.as_raw_fd(), leaf.as_ptr(), 0o700) } != 0 {
        return Err(errno_io_error("create", destination, errno()));
    }
    let root = parent.child_for(&leaf, "open", destination, destination)?;
    let mut directories = std::collections::BTreeMap::new();
    directories.insert(String::new(), root);
    for (path, bytes) in files {
        let file_path = destination.join(path);
        let mut prefix = String::new();
        let mut components = path.split('/').peekable();
        while let Some(component) = components.next() {
            if component.is_empty() || matches!(component, "." | "..") {
                return Err(invalid_path());
            }
            let encoded = name(OsStr::new(component))?;
            let current = directories.get(&prefix).ok_or_else(|| {
                io_error("create", &file_path, "parent directory was not created")
            })?;
            if components.peek().is_none() {
                let mut output = current.create(&encoded, &file_path)?;
                output
                    .write_all(bytes)
                    .and_then(|_| output.sync_all())
                    .map_err(|error| std_io_error("write", &file_path, error))?;
            } else {
                let next = if prefix.is_empty() {
                    component.into()
                } else {
                    format!("{prefix}/{component}")
                };
                let dir_path = destination.join(&next);
                if !directories.contains_key(&next) {
                    if unsafe { libc::mkdirat(current.file.as_raw_fd(), encoded.as_ptr(), 0o700) }
                        != 0
                    {
                        return Err(errno_io_error("create", &dir_path, errno()));
                    }
                    let child = current.child_for(&encoded, "open", &dir_path, &dir_path)?;
                    directories.insert(next.clone(), child);
                }
                prefix = next;
            }
        }
    }
    for directory in directories.values().rev() {
        directory.sync()?;
    }
    parent.sync()
}
