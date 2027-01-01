// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! File access on this machine for the kernel file requests (External Agents v2).
//!
//! The kernel runs as an OS user and can touch what that user can: these
//! requests add no power over a terminal on the kernel, only a transfer that
//! is chunked, resumable and checked by sha256. Paths are absolute or `~/`.
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};

use crate::error::DaemonError;
use crate::local::{
    KernelDirectoryEntry, KernelFileKind, KernelFileStat, ListKernelDirectoryRequest,
    LocalDaemonResponse, ReadKernelFileRequest, StatKernelFileRequest, WriteKernelFileRequest,
    KERNEL_FILE_MAX_CHUNK_BYTES,
};
use crate::machine_files::StateGuard;

/// Directory listings stop here and say so.
const MAX_DIRECTORY_ENTRIES: usize = 2000;
const PARTIAL_SUFFIX: &str = ".chariox-partial";
/// A client sends the chunks of an upload without waiting for each answer, and each runs on its own
/// thread, so one can start before the chunk ahead of it has landed. It waits that long for the
/// staged bytes to reach its offset before it is refused as out of order. On a slow uplink the chunk
/// ahead can land a whole queue of chunks later: as long as the client waits for any answer.
const TURN_WAIT: Duration = Duration::from_secs(30);
const TURN_POLL: Duration = Duration::from_millis(2);

mod staging_locks;
#[cfg(any(test, feature = "test-support"))]
mod test_write_pause;
mod upload_attempts;

pub fn fail(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

pub fn io_failure(path: &Path, error: &std::io::Error) -> DaemonError {
    match error.kind() {
        std::io::ErrorKind::NotFound => fail(
            "file_not_found",
            format!(
                "{} does not exist; check the path with a directory listing.",
                path.display()
            ),
        ),
        std::io::ErrorKind::PermissionDenied => fail(
            "file_permission_denied",
            format!("The kernel's user may not access {}.", path.display()),
        ),
        _ => fail(
            "file_io_failed",
            format!("Could not access {}: {error}.", path.display()),
        ),
    }
}

/// `~/x` becomes the kernel user's home; anything else must be absolute. The kernel's own state
/// and the Vault are not files of the machine as far as this service goes.
pub fn resolve(path: &str, guard: &StateGuard) -> Result<PathBuf, DaemonError> {
    let resolved = match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| {
                fail(
                    "file_path_invalid",
                    "This kernel has no home directory; use an absolute path.",
                )
            })?
            .join(rest),
        None => PathBuf::from(path),
    };
    if !resolved.is_absolute() {
        return Err(fail(
            "file_path_invalid",
            format!("\"{path}\" is not an absolute path; start it with / or ~/."),
        ));
    }
    guard
        .check(&resolved)
        .map_err(|message| fail("file_state_protected", message))?;
    Ok(resolved)
}

fn folder_failure(folder: &Path, error: &std::io::Error) -> DaemonError {
    use std::io::ErrorKind;
    let (code, reason) = match error.kind() {
        ErrorKind::NotFound => return fail(
            "file_destination_missing",
            format!("Destination folder {} no longer exists. Recreate it or choose another folder, then upload again.", folder.display()),
        ),
        ErrorKind::NotADirectory | ErrorKind::AlreadyExists => {
            ("file_not_a_file", "a file blocks the path")
        }
        ErrorKind::PermissionDenied => (
            "file_permission_denied",
            "the kernel's user lacks permission",
        ),
        _ => {
            return fail(
                "file_io_failed",
                format!(
                "Could not prepare folder {}: {error}. Check the path or choose another folder.",
                folder.display()
            ),
            )
        }
    };
    fail(
        code,
        format!("Could not prepare folder {} because {reason}. Fix the folder path or choose another folder.", folder.display()),
    )
}

/// A machine destination is checked before any parent is created and again at its resolved path.
pub fn prepare_write_target(path: &Path, guard: &StateGuard) -> Result<PathBuf, DaemonError> {
    let name = path.file_name().ok_or_else(|| {
        fail(
            "file_path_invalid",
            format!("{} names no file. Choose a file path.", path.display()),
        )
    })?;
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(fail(
            "file_path_invalid",
            format!(
                "{} contains '..'. Use the full path to the destination.",
                path.display()
            ),
        ));
    }
    let folder = path.parent().expect("an absolute file path has a parent");
    guard
        .check_write(folder)
        .map_err(|message| fail("file_state_protected", message))?;
    std::fs::create_dir_all(folder).map_err(|error| folder_failure(folder, &error))?;
    let target = folder
        .canonicalize()
        .map_err(|error| folder_failure(folder, &error))?
        .join(name);
    guard
        .check_write(&target)
        .map_err(|message| fail("file_state_protected", message))?;
    Ok(target)
}

fn partial_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PARTIAL_SUFFIX);
    PathBuf::from(name)
}

fn kind_of(file_type: std::fs::FileType) -> KernelFileKind {
    if file_type.is_symlink() {
        KernelFileKind::Symlink
    } else if file_type.is_dir() {
        KernelFileKind::Directory
    } else if file_type.is_file() {
        KernelFileKind::File
    } else {
        KernelFileKind::Other
    }
}

fn modified_ms(metadata: &std::fs::Metadata) -> Option<u64> {
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(modified.as_millis()).ok()
}

fn sha256_of(path: &Path) -> Result<String, DaemonError> {
    let file = std::fs::File::open(path).map_err(|e| io_failure(path, &e))?;
    sha256_of_open(&file, path)
}

/// Hashes the open file from its first byte, whatever its descriptor offset.
pub fn sha256_of_open(file: &std::fs::File, path: &Path) -> Result<String, DaemonError> {
    use std::os::unix::fs::FileExt;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 256 * 1024];
    let mut offset = 0_u64;
    loop {
        let read = file
            .read_at(&mut buffer, offset)
            .map_err(|e| io_failure(path, &e))?;
        if read == 0 {
            return Ok(format!("{:x}", hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
        offset += read as u64;
    }
}

pub fn stat(
    request: &StatKernelFileRequest,
    guard: &StateGuard,
) -> Result<LocalDaemonResponse, DaemonError> {
    let path = resolve(&request.path, guard)?;
    let partial = std::fs::symlink_metadata(partial_of(&path))
        .ok()
        .filter(trusted_staging);
    let partial_size = partial.as_ref().map(std::fs::Metadata::len);
    let partial_upload_id = partial.as_ref().map(upload_attempts::resumable_id);
    let stat = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => {
            let followed = std::fs::metadata(&path).unwrap_or_else(|_| metadata.clone());
            let kind = kind_of(followed.file_type());
            let hashed = request.with_sha256 && kind == KernelFileKind::File;
            KernelFileStat {
                path: path.display().to_string(),
                exists: true,
                kind: Some(kind),
                size: Some(followed.len()),
                modified_ms: modified_ms(&followed),
                revision: Some(crate::agent_file_copy::revision(&followed)),
                mode: Some(followed.mode() & 0o7777),
                sha256: if hashed {
                    Some(sha256_of(&path)?)
                } else {
                    None
                },
                partial_size,
                partial_upload_id,
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => KernelFileStat {
            path: path.display().to_string(),
            exists: false,
            kind: None,
            size: None,
            modified_ms: None,
            revision: None,
            mode: None,
            sha256: None,
            partial_size,
            partial_upload_id,
        },
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotADirectory | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            return Err(folder_failure(path.parent().unwrap_or(&path), &error));
        }
        Err(error) => return Err(io_failure(&path, &error)),
    };
    Ok(LocalDaemonResponse::KernelFileStat { stat })
}

fn effective_kind(entry: &KernelDirectoryEntry) -> KernelFileKind {
    match (entry.kind, entry.target_kind) {
        (KernelFileKind::Symlink, Some(target)) => target,
        (kind, _) => kind,
    }
}

fn kind_rank(entry: &KernelDirectoryEntry) -> u8 {
    match effective_kind(entry) {
        KernelFileKind::Directory => 0,
        KernelFileKind::File => 1,
        KernelFileKind::Symlink | KernelFileKind::Other => 2,
    }
}

enum NameUnit<'a> {
    Char(char),
    Number(&'a str),
}

struct NameUnits<'a> {
    rest: &'a str,
    lower: Option<std::char::ToLowercase>,
}

impl<'a> NameUnits<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            rest: input,
            lower: None,
        }
    }
}

impl<'a> Iterator for NameUnits<'a> {
    type Item = NameUnit<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(lower) = self.lower.as_mut() {
            if let Some(ch) = lower.next() {
                return Some(NameUnit::Char(ch));
            }
            self.lower = None;
        }
        let first = self.rest.chars().next()?;
        if first.is_ascii_digit() {
            let end = self
                .rest
                .bytes()
                .position(|byte| !byte.is_ascii_digit())
                .unwrap_or(self.rest.len());
            let digits = &self.rest[..end];
            self.rest = &self.rest[end..];
            return Some(NameUnit::Number(digits.trim_start_matches('0')));
        }
        self.rest = &self.rest[first.len_utf8()..];
        let mut lower = first.to_lowercase();
        let ch = lower.next()?;
        self.lower = Some(lower);
        Some(NameUnit::Char(ch))
    }
}

fn compare_names_natural(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut left = NameUnits::new(a);
    let mut right = NameUnits::new(b);
    loop {
        match (left.next(), right.next()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) => {
                let ord = match (l, r) {
                    (NameUnit::Number(x), NameUnit::Number(y)) => {
                        x.len().cmp(&y.len()).then_with(|| x.cmp(y))
                    }
                    (NameUnit::Char(x), NameUnit::Char(y)) => x.cmp(&y),
                    // Digits are always parsed as NameUnit::Number, never NameUnit::Char.
                    (NameUnit::Number(_), NameUnit::Char(y)) => '0'.cmp(&y),
                    (NameUnit::Char(x), NameUnit::Number(_)) => x.cmp(&'0'),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn compare_directory_entries(
    left: &KernelDirectoryEntry,
    right: &KernelDirectoryEntry,
) -> std::cmp::Ordering {
    kind_rank(left)
        .cmp(&kind_rank(right))
        .then_with(|| compare_names_natural(&left.name, &right.name))
}

pub fn list(
    request: &ListKernelDirectoryRequest,
    guard: &StateGuard,
) -> Result<LocalDaemonResponse, DaemonError> {
    let path = resolve(&request.path, guard)?;
    guard
        .check_write(&path)
        .map_err(|message| fail("file_state_protected", message))?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&path).map_err(|e| io_failure(&path, &e))? {
        let entry = entry.map_err(|e| io_failure(&path, &e))?;
        // The kernel's own folders are not listed, not even by name.
        if guard.check_write(&entry.path()).is_err() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        // A link shows what it points to, as a file manager does; a broken one stays a link.
        let followed = std::fs::metadata(entry.path());
        let target_kind = match (&followed, metadata.file_type().is_symlink()) {
            (Ok(followed), true) => Some(kind_of(followed.file_type())),
            _ => None,
        };
        let followed = followed.unwrap_or_else(|_| metadata.clone());
        entries.push(KernelDirectoryEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            kind: kind_of(metadata.file_type()),
            target_kind,
            size: followed.len(),
            modified_ms: modified_ms(&followed),
            revision: crate::agent_file_copy::revision(&followed),
            mode: followed.mode() & 0o7777,
        });
    }
    entries.sort_by(compare_directory_entries);
    let first = usize::try_from(request.offset).unwrap_or(usize::MAX);
    let page: Vec<_> = entries
        .iter()
        .skip(first)
        .take(MAX_DIRECTORY_ENTRIES)
        .cloned()
        .collect();
    let truncated = first.saturating_add(page.len()) < entries.len();
    Ok(LocalDaemonResponse::KernelDirectoryListed {
        path: path.display().to_string(),
        entries: page,
        truncated,
    })
}

pub fn read(
    request: &ReadKernelFileRequest,
    guard: &StateGuard,
) -> Result<LocalDaemonResponse, DaemonError> {
    if request.length > KERNEL_FILE_MAX_CHUNK_BYTES {
        return Err(fail(
            "file_chunk_too_large",
            format!("Read at most {KERNEL_FILE_MAX_CHUNK_BYTES} bytes per request."),
        ));
    }
    let path = resolve(&request.path, guard)?;
    let mut file = std::fs::File::open(&path).map_err(|e| io_failure(&path, &e))?;
    let metadata = file.metadata().map_err(|e| io_failure(&path, &e))?;
    if !metadata.is_file() {
        return Err(fail(
            "file_not_a_file",
            format!(
                "{} is not a regular file; list a directory to see its files.",
                path.display()
            ),
        ));
    }
    file.seek(SeekFrom::Start(request.offset))
        .map_err(|e| io_failure(&path, &e))?;
    let mut data = Vec::new();
    file.take(request.length)
        .read_to_end(&mut data)
        .map_err(|e| io_failure(&path, &e))?;
    let eof = request.offset.saturating_add(data.len() as u64) >= metadata.len();
    Ok(LocalDaemonResponse::KernelFileChunk {
        path: path.display().to_string(),
        offset: request.offset,
        data_base64: STANDARD.encode(&data),
        size: metadata.len(),
        eof,
    })
}

fn missing_destination(path: &Path) -> Option<DaemonError> {
    let folder = path.parent()?;
    let error = std::fs::metadata(folder).err()?;
    (error.kind() == std::io::ErrorKind::NotFound).then(|| folder_failure(folder, &error))
}

fn upload_failure(path: &Path, error: &std::io::Error) -> DaemonError {
    if error.kind() == std::io::ErrorKind::NotFound {
        if let Some(error) = missing_destination(path) {
            return error;
        }
    }
    io_failure(path, error)
}

/// Opens the upload's staging file without trusting what is already at the predictable name:
/// a first chunk replaces whatever is there, a later chunk continues only the private regular
/// file this user made (another user of a shared directory may have planted a link or a file).
fn open_staging(
    partial: &Path,
    path: &Path,
    offset: u64,
    upload_id: Option<uuid::Uuid>,
) -> Result<std::fs::File, DaemonError> {
    use std::os::unix::fs::OpenOptionsExt;
    let untrusted = || {
        fail(
            "file_staging_untrusted",
            format!(
                "The unfinished upload for {} has changed. Choose another destination or restart the upload from offset 0.",
                path.display()
            ),
        )
    };
    if offset == 0 {
        match std::fs::remove_file(partial) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_failure(path, &e)),
        }
        // Private from the first byte: the unfinished upload may become a credentials file.
        // A new file stays private; replacing one takes the replaced file's permissions on finish.
        return std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(partial)
            .map_err(|e| upload_failure(path, &e))
            .and_then(|file| {
                // The descriptor holds its exclusive lock through admission, append and
                // publication; a resumed ID cannot overtake an admitted chunk on this inode.
                fs2::FileExt::lock_exclusive(&file).map_err(|e| io_failure(path, &e))?;
                if let Some(id) = upload_id {
                    let metadata = file.metadata().map_err(|e| io_failure(path, &e))?;
                    if !upload_attempts::begin(partial, id, &metadata) {
                        return Err(upload_changed(path));
                    }
                }
                Ok(file)
            });
    }
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(partial)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            upload_attempts::forget(partial, upload_id);
            return Err(missing_destination(path).unwrap_or_else(|| offset_mismatch(path, 0)));
        }
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(untrusted()),
        Err(e) => return Err(io_failure(path, &e)),
    };
    let metadata = file.metadata().map_err(|e| io_failure(path, &e))?;
    if !trusted_staging(&metadata) {
        return Err(untrusted());
    }
    fs2::FileExt::lock_exclusive(&file).map_err(|e| io_failure(path, &e))?;
    let metadata = file.metadata().map_err(|e| io_failure(path, &e))?;
    if !trusted_staging(&metadata) {
        return Err(untrusted());
    }
    if upload_id.is_some_and(|id| !upload_attempts::matches(partial, id, &metadata)) {
        return Err(upload_changed(path));
    }
    if metadata.len() != offset {
        return Err(offset_mismatch(path, metadata.len()));
    }
    if let Some(id) = upload_id {
        if !upload_attempts::claim(partial, id, &metadata) {
            return Err(upload_changed(path));
        }
    }
    Ok(file)
}

fn trusted_staging(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let own_uid = unsafe { libc::geteuid() };
    metadata.is_file() && metadata.uid() == own_uid && metadata.permissions().mode() & 0o077 == 0
}

/// Holds a chunk that is ahead of the staged bytes until the chunks before it have landed. A chunk
/// at a wrong offset still ends as `file_offset_mismatch`, after this wait.
fn wait_for_turn(
    partial: &Path,
    path: &Path,
    offset: u64,
    upload_id: Option<uuid::Uuid>,
) -> Result<(), DaemonError> {
    let deadline = Instant::now() + TURN_WAIT;
    while offset > 0 && Instant::now() < deadline {
        match std::fs::symlink_metadata(partial) {
            // An established attempt refuses a replaced staging file at open. A new
            // attempt still waits for its opener to replace any stale untrusted name.
            Ok(metadata)
                if !trusted_staging(&metadata) && upload_id.is_none_or(upload_attempts::known) =>
            {
                break
            }
            Ok(metadata)
                if metadata.len() >= offset
                    && upload_id
                        .is_none_or(|id| upload_attempts::matches(partial, id, &metadata)) =>
            {
                break
            }
            // The first chunk creates the folders and may still be on its way: only an upload
            // already started here has lost its folder.
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && upload_id.is_some_and(upload_attempts::known) =>
            {
                if let Some(error) = missing_destination(path) {
                    // This attempt ends here; a retry to the same path starts over.
                    upload_attempts::forget(partial, upload_id);
                    return Err(error);
                }
            }
            _ => {}
        }
        std::thread::sleep(TURN_POLL);
    }
    Ok(())
}

fn upload_changed(path: &Path) -> DaemonError {
    fail("file_upload_changed", format!("The unfinished upload for {} belongs to another attempt or changed. Run the upload again to read its current resumable state.", path.display()))
}

fn offset_mismatch(path: &Path, have: u64) -> DaemonError {
    fail(
        "file_offset_mismatch",
        format!(
            "{} has {have} bytes of this upload; continue at offset {have}.",
            path.display()
        ),
    )
}

pub fn write(
    request: &WriteKernelFileRequest,
    guard: &StateGuard,
) -> Result<LocalDaemonResponse, DaemonError> {
    let data = STANDARD
        .decode(&request.data_base64)
        .map_err(|_| fail("file_path_invalid", "data_base64 is not valid base64."))?;
    if data.len() as u64 > KERNEL_FILE_MAX_CHUNK_BYTES {
        return Err(fail(
            "file_chunk_too_large",
            format!("Write at most {KERNEL_FILE_MAX_CHUNK_BYTES} bytes per request."),
        ));
    }
    let path = resolve(&request.path, guard)?;
    guard
        .check_write(&path)
        .map_err(|message| fail("file_state_protected", message))?;
    let target = if request.offset == 0 {
        prepare_write_target(&path, guard)?
    } else {
        path.clone()
    };
    let staging = partial_of(&target);
    guard.check_write(&staging).map_err(|_| fail(
        "file_state_protected",
        format!("The upload for {} overlaps the kernel's own state or Vault. Choose another file path.", path.display()),
    ))?;
    let written = write_at(
        &target,
        &staging,
        &StagedChunk {
            upload_id: Some(request.upload_id),
            offset: request.offset,
            total_size: request.total_size,
            data: &data,
            overwrite: request.overwrite,
            sha256: request.sha256.as_deref(),
        },
    )?;
    Ok(LocalDaemonResponse::KernelFileWritten {
        path: path.display().to_string(),
        received: written.received,
        complete: written.sha256.is_some(),
        sha256: written.sha256,
    })
}

/// One chunk of an upload into an already resolved path.
pub struct StagedChunk<'a> {
    /// External windowed uploads carry an attempt ID; internal workspace slices are serial.
    pub upload_id: Option<uuid::Uuid>,
    pub offset: u64,
    pub total_size: u64,
    pub data: &'a [u8],
    pub overwrite: bool,
    /// Checked against the whole file before it appears under its name.
    pub sha256: Option<&'a str>,
}

/// Where an upload stands after a chunk: the bytes staged so far, and the digest of the file once
/// it is complete and installed.
pub struct StagedWrite {
    pub received: u64,
    pub sha256: Option<String>,
}

fn check_write_destination(path: &Path, overwrite: bool) -> Result<(), DaemonError> {
    let existing = std::fs::symlink_metadata(path);
    if existing.is_ok() && !overwrite {
        return Err(fail(
            "file_exists",
            format!(
                "{} already exists; send overwrite to replace it.",
                path.display()
            ),
        ));
    }
    if existing.as_ref().is_ok_and(|m| m.is_dir()) {
        return Err(fail(
            "file_not_a_file",
            format!(
                "{} is a directory; choose a file path inside it.",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Stages `chunk` for `path` in the file `staging` and installs the file when its last byte lands;
/// nothing appears under the name before then, and an existing file is replaced only with
/// `overwrite`.
pub fn write_at(
    path: &Path,
    staging: &Path,
    chunk: &StagedChunk<'_>,
) -> Result<StagedWrite, DaemonError> {
    let partial = staging.to_path_buf();
    check_write_destination(path, chunk.overwrite)?;
    let end = chunk
        .offset
        .checked_add(chunk.data.len() as u64)
        .ok_or_else(|| {
            fail(
                "file_offset_mismatch",
                format!(
                    "The chunk offset {} and length {} overflow the file size.",
                    chunk.offset,
                    chunk.data.len()
                ),
            )
        })?;
    if end > chunk.total_size {
        return Err(fail(
            "file_offset_mismatch",
            format!(
                "The chunk ends at {end}, past total_size {}.",
                chunk.total_size
            ),
        ));
    }
    wait_for_turn(&partial, path, chunk.offset, chunk.upload_id)?;
    #[cfg(any(test, feature = "test-support"))]
    test_write_pause::at_staging_lock(&partial, chunk.upload_id);
    // A fresh opener replaces the inode. Coordinate its name with older writers
    // through publication and cleanup, after any wait for the offset-zero opener.
    let staging_lock = staging_locks::for_path(&partial);
    let _staging = staging_lock
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    check_write_destination(path, chunk.overwrite)?;
    let mut file = open_staging(&partial, path, chunk.offset, chunk.upload_id)?;
    #[cfg(any(test, feature = "test-support"))]
    test_write_pause::after_admission(&partial, chunk.upload_id);
    file.write_all(chunk.data)
        .map_err(|e| io_failure(path, &e))?;
    file.flush().map_err(|e| io_failure(path, &e))?;
    if let Some(id) = chunk.upload_id {
        let metadata = file.metadata().map_err(|e| io_failure(path, &e))?;
        let current = std::fs::symlink_metadata(&partial).map_err(|_| staging_replaced(path))?;
        if current.dev() != metadata.dev()
            || current.ino() != metadata.ino()
            || !upload_attempts::progress(&partial, id, &metadata, chunk.offset, chunk.data)
        {
            return Err(upload_changed(path));
        }
    }
    if end < chunk.total_size {
        return Ok(StagedWrite {
            received: end,
            sha256: None,
        });
    }
    #[cfg(any(test, feature = "test-support"))]
    test_write_pause::at_publication(&partial, chunk.upload_id);
    let sha256 = publish(
        &file,
        &partial,
        path,
        chunk.upload_id,
        chunk.overwrite,
        chunk.sha256,
    )?;
    // Published: this upload is over. A refused publish keeps its staged bytes, so it stays known.
    upload_attempts::forget(&partial, chunk.upload_id);
    Ok(StagedWrite {
        received: end,
        sha256: Some(sha256),
    })
}

/// Bytes the staging file `staging` of an unfinished upload holds.
pub fn staged_bytes(staging: &Path) -> u64 {
    std::fs::symlink_metadata(staging)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map_or(0, |metadata| metadata.len())
}

/// Drops the staging file `staging` of an unfinished upload.
pub fn discard_staging(staging: &Path) {
    let staging_lock = staging_locks::for_path(staging);
    let _staging = staging_lock
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    upload_attempts::forget(staging, None);
    let _ = std::fs::remove_file(staging);
    crate::prompt_attachment_storage::prune_empty_upload_cache_dir_if_inside(staging);
}

fn staging_replaced(path: &Path) -> DaemonError {
    if let Some(error) = missing_destination(path) {
        return error;
    }
    fail(
        "file_staging_untrusted",
        format!(
            "The unfinished upload for {} was replaced while it finished. Upload the file again.",
            path.display()
        ),
    )
}

fn names_the_open_file(path: &Path, file: &std::fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::symlink_metadata(path), file.metadata()) {
        (Ok(named), Ok(open)) => named.dev() == open.dev() && named.ino() == open.ino(),
        _ => false,
    }
}

/// Installs the staged file over `path`. The file being replaced stays under another name until
/// the install is verified, so a staging name swapped at the last moment costs nothing: the
/// foreign file is removed and the original put back.
fn replace(file: &std::fs::File, partial: &Path, path: &Path) -> Result<(), DaemonError> {
    let mut previous = path.as_os_str().to_owned();
    previous.push(format!(
        ".chariox-previous-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let previous = PathBuf::from(previous);
    let kept = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        && std::fs::hard_link(path, &previous).is_ok();
    if let Err(error) = std::fs::rename(partial, path) {
        if kept {
            let _ = std::fs::remove_file(&previous);
        }
        return Err(upload_failure(path, &error));
    }
    if names_the_open_file(path, file) {
        if kept {
            let _ = std::fs::remove_file(&previous);
        }
        return Ok(());
    }
    let _ = std::fs::remove_file(path);
    if kept {
        let _ = std::fs::rename(&previous, path);
    }
    Err(staging_replaced(path))
}

/// Verifies, sets the permissions of and installs the staged upload through the descriptor that
/// received it: another user of a shared directory can swap the staging name at any moment, so
/// no step trusts the name, and a swap that wins the race is removed again and reported.
fn publish(
    file: &std::fs::File,
    partial: &Path,
    path: &Path,
    upload_id: Option<uuid::Uuid>,
    overwrite: bool,
    expected_sha256: Option<&str>,
) -> Result<String, DaemonError> {
    let sha256 = match upload_id.and_then(|id| {
        file.metadata()
            .ok()
            .and_then(|metadata| upload_attempts::digest(partial, id, &metadata))
    }) {
        Some(digest) => digest,
        None => sha256_of_open(file, path)?,
    };
    if let Some(expected) = expected_sha256 {
        if !expected.eq_ignore_ascii_case(&sha256) {
            let _ = std::fs::remove_file(partial);
            crate::prompt_attachment_storage::prune_empty_upload_cache_dir_if_inside(partial);
            return Err(fail(
                "file_hash_mismatch",
                format!("The received file hashes to {sha256}, not {expected}; nothing was kept. Upload it again."),
            ));
        }
    }
    if !names_the_open_file(partial, file) {
        return Err(staging_replaced(path));
    }
    if overwrite {
        // Replacing a file keeps its permissions (a 0600 credentials file stays private).
        if let Ok(existing) = std::fs::metadata(path) {
            file.set_permissions(existing.permissions())
                .map_err(|e| io_failure(path, &e))?;
        }
        replace(file, partial, path)?;
    } else {
        // A hard link fails when something appeared at `path` meanwhile; a rename would replace it.
        std::fs::hard_link(partial, path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                fail(
                    "file_exists",
                    format!(
                        "{} already exists; send overwrite to replace it.",
                        path.display()
                    ),
                )
            } else {
                upload_failure(path, &error)
            }
        })?;
        if !names_the_open_file(path, file) {
            let _ = std::fs::remove_file(path);
            return Err(staging_replaced(path));
        }
        let _ = std::fs::remove_file(partial);
    }
    Ok(sha256)
}

#[cfg(test)]
mod tests {
    use super::*;

    // These tests run with nothing protected; the guard has its own tests.
    fn stat(request: &StatKernelFileRequest) -> Result<LocalDaemonResponse, DaemonError> {
        super::stat(request, &StateGuard::default())
    }
    fn list(request: &ListKernelDirectoryRequest) -> Result<LocalDaemonResponse, DaemonError> {
        super::list(request, &StateGuard::default())
    }
    fn read(request: &ReadKernelFileRequest) -> Result<LocalDaemonResponse, DaemonError> {
        super::read(request, &StateGuard::default())
    }
    fn write(request: &WriteKernelFileRequest) -> Result<LocalDaemonResponse, DaemonError> {
        super::write(request, &StateGuard::default())
    }

    fn scratch() -> crate::test_support::TestTempDir {
        crate::test_support::TestTempDir::new("kernel-files")
    }

    fn chunk(
        path: &Path,
        offset: u64,
        bytes: &[u8],
        total: u64,
        sha: Option<&str>,
    ) -> WriteKernelFileRequest {
        WriteKernelFileRequest {
            upload_id: uuid::Uuid::from_bytes(
                Sha256::digest(path.to_string_lossy().as_bytes())[..16]
                    .try_into()
                    .unwrap(),
            ),
            path: path.display().to_string(),
            offset,
            data_base64: STANDARD.encode(bytes),
            total_size: total,
            sha256: sha.map(str::to_string),
            overwrite: false,
        }
    }

    fn code(error: DaemonError) -> String {
        match error {
            DaemonError::MachineRequest { code, .. } => code,
            other => panic!("not a kernel file error: {other}"),
        }
    }

    fn written(response: LocalDaemonResponse) -> (u64, bool, Option<String>) {
        let LocalDaemonResponse::KernelFileWritten {
            received,
            complete,
            sha256,
            ..
        } = response
        else {
            panic!("not a write answer")
        };
        (received, complete, sha256)
    }

    #[test]
    fn first_upload_chunk_creates_parents_only_inside_the_allowed_path() {
        let dir = scratch();
        let target = dir.join("a/b/c/file.txt");
        assert!(written(write(&chunk(&target, 0, b"new", 3, None)).unwrap()).1);
        assert_eq!(std::fs::read(&target).unwrap(), b"new");

        let protected = dir.join("private");
        std::fs::create_dir(&protected).unwrap();
        let guard = StateGuard::new(Some(protected.to_str().unwrap()));
        let link = dir.join("shortcut");
        std::os::unix::fs::symlink(&protected, &link).unwrap();
        for target in [link.join("new/file"), dir.join("a/../private/new/file")] {
            let error = super::write(&chunk(&target, 0, b"new", 3, None), &guard).unwrap_err();
            assert_eq!(code(error), "file_state_protected");
        }
        assert!(!protected.join("new").exists());
    }

    #[test]
    fn parent_and_staging_errors_refer_to_the_requested_path() {
        let dir = scratch();
        let blocked = dir.join("blocked");
        std::fs::write(&blocked, b"file").unwrap();
        let target = blocked.join("folder/file");
        let probe = stat(&StatKernelFileRequest {
            path: target.display().to_string(),
            with_sha256: false,
        })
        .unwrap_err();
        let write_error = write(&chunk(&target, 0, b"new", 3, None)).unwrap_err();
        for error in [probe, write_error] {
            let message = error.to_string();
            assert!(message.contains(&blocked.join("folder").display().to_string()));
            assert!(message.contains("a file blocks the path"));
            assert!(!message.contains(PARTIAL_SUFFIX));
        }

        let target = dir.join("upload");
        std::fs::create_dir(partial_of(&target)).unwrap();
        let error = write(&chunk(&target, 0, b"new", 3, None)).unwrap_err();
        for error in [error, staging_replaced(&target)] {
            let message = error.to_string();
            assert!(message.contains(&target.display().to_string()));
            assert!(!message.contains(PARTIAL_SUFFIX));
        }
    }

    #[test]
    fn continuing_an_upload_names_the_destination_folder_that_disappeared() {
        let dir = scratch();
        let folder = dir.join("incoming");
        let target = folder.join("upload.txt");
        write(&chunk(&target, 0, b"a", 2, None)).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();

        let error = write(&chunk(&target, 1, b"b", 2, None)).unwrap_err();
        let message = error.to_string();
        assert_eq!(code(error), "file_destination_missing");
        assert!(message.contains(&format!(
            "Destination folder {} no longer exists",
            folder.display()
        )));
        assert!(message.contains("Recreate it or choose another folder"));
        assert!(!message.contains(PARTIAL_SUFFIX));
        assert!(!folder.exists());
    }

    // The record of an upload that failed (its folder was removed) must not make a retried
    // upload to the same path reject its own out-of-order startup.
    #[test]
    fn a_retried_upload_after_a_removed_folder_still_waits_for_its_first_chunk() {
        let dir = scratch();
        let target = dir.join("incoming/nested/retry.bin");
        let sha = format!("{:x}", Sha256::digest(b"abcdef"));
        write(&chunk(&target, 0, b"abc", 6, Some(&sha))).unwrap();
        std::fs::remove_dir_all(dir.join("incoming")).unwrap();
        let error = write(&chunk(&target, 3, b"def", 6, Some(&sha))).unwrap_err();
        assert_eq!(code(error), "file_destination_missing");

        // The retry starts from offset 0, but its later chunk runs first and the folders are gone.
        let mut first = chunk(&target, 0, b"abc", 6, Some(&sha));
        first.upload_id = uuid::Uuid::new_v4();
        let mut second = chunk(&target, 3, b"def", 6, Some(&sha));
        second.upload_id = first.upload_id;
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            write(&first)
        });
        let outcome = written(write(&second).unwrap());
        assert_eq!(outcome.0, 6);
        assert_eq!(written(late.join().unwrap().unwrap()).0, 3);
        assert_eq!(std::fs::read(&target).unwrap(), b"abcdef");
    }

    // The record of an abandoned upload must not make a retried
    // upload to the same path reject its own out-of-order startup.
    #[test]
    fn an_abandoned_upload_without_a_reported_error_does_not_reject_the_retry() {
        let dir = scratch();
        let target = dir.join("incoming/nested/retry.bin");
        let sha = format!("{:x}", Sha256::digest(b"abcdef"));
        write(&chunk(&target, 0, b"abc", 6, Some(&sha))).unwrap();
        std::fs::remove_dir_all(dir.join("incoming")).unwrap();

        // The retry starts from offset 0, but its later chunk runs first and the folders are gone.
        let mut first = chunk(&target, 0, b"abc", 6, Some(&sha));
        first.upload_id = uuid::Uuid::new_v4();
        let mut second = chunk(&target, 3, b"def", 6, Some(&sha));
        second.upload_id = first.upload_id;
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            write(&first)
        });
        let outcome = written(write(&second).unwrap());
        assert_eq!(outcome.0, 6);
        assert_eq!(written(late.join().unwrap().unwrap()).0, 3);
        assert_eq!(std::fs::read(&target).unwrap(), b"abcdef");
    }

    #[test]
    fn a_new_attempt_waits_for_its_opener_even_when_the_old_partial_has_enough_bytes() {
        let dir = scratch();
        let target = dir.join("replace-partial.bin");
        write(&chunk(&target, 0, b"abc", 6, None)).unwrap();
        let mut first = chunk(&target, 0, b"xyz", 6, None);
        first.upload_id = uuid::Uuid::new_v4();
        let mut second = chunk(&target, 3, b"uvw", 6, None);
        second.upload_id = first.upload_id;
        let opener = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            write(&first)
        });
        assert!(written(write(&second).unwrap()).1);
        assert_eq!(written(opener.join().unwrap().unwrap()).0, 3);
        assert_eq!(std::fs::read(&target).unwrap(), b"xyzuvw");
    }

    #[test]
    fn a_late_chunk_of_an_old_attempt_cannot_append_or_publish_the_new_one() {
        let dir = scratch();
        let target = dir.join("late-old-attempt.bin");
        write(&chunk(&target, 0, b"abc", 9, None)).unwrap();
        let mut first = chunk(&target, 0, b"xyz", 9, None);
        first.upload_id = uuid::Uuid::new_v4();
        write(&first).unwrap();
        assert_eq!(
            code(write(&chunk(&target, 3, b"defghi", 9, None)).unwrap_err()),
            "file_upload_changed"
        );
        assert!(
            !target.exists(),
            "the old attempt must not publish the new partial"
        );
        assert_eq!(std::fs::read(partial_of(&target)).unwrap(), b"xyz");
        let mut last = chunk(&target, 3, b"uvw123", 9, None);
        last.upload_id = first.upload_id;
        assert!(written(write(&last).unwrap()).1);
        assert_eq!(std::fs::read(&target).unwrap(), b"xyzuvw123");
    }

    #[test]
    fn stat_resumes_a_partial_after_the_kernel_forgot_the_attempt() {
        let dir = scratch();
        let target = dir.join("resumed-after-restart.bin");
        write(&chunk(&target, 0, b"abc", 9, None)).unwrap();
        upload_attempts::forget(&partial_of(&target), None);
        let LocalDaemonResponse::KernelFileStat { stat } = stat(&StatKernelFileRequest {
            path: target.display().to_string(),
            with_sha256: false,
        })
        .unwrap() else {
            panic!("a stat response")
        };
        assert_eq!(stat.partial_size, Some(3));
        let mut next = chunk(&target, 3, b"def", 9, None);
        next.upload_id = stat
            .partial_upload_id
            .expect("a partial has its current identity");
        assert_eq!(written(write(&next).unwrap()).0, 6);
        let mut last = chunk(&target, 6, b"ghi", 9, None);
        last.upload_id = next.upload_id;
        assert!(written(write(&last).unwrap()).1);
        assert_eq!(std::fs::read(&target).unwrap(), b"abcdefghi");
    }

    #[test]
    fn an_upload_through_a_directory_alias_keeps_its_attempt_identity() {
        for early in [false, true] {
            let dir = scratch();
            let real = dir.join("real");
            std::fs::create_dir(&real).unwrap();
            let alias = dir.join("alias");
            std::os::unix::fs::symlink(&real, &alias).unwrap();
            let target = alias.join("nested/file.bin");
            if !early {
                std::fs::create_dir(real.join("nested")).unwrap();
            }
            let mut first = chunk(&target, 0, b"abc", 6, None);
            first.upload_id = uuid::Uuid::new_v4();
            let mut second = chunk(&target, 3, b"def", 6, None);
            second.upload_id = first.upload_id;
            let opener = if early {
                Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(100));
                    write(&first)
                }))
            } else {
                assert_eq!(written(write(&first).unwrap()).0, 3);
                None
            };
            let result = write(&second);
            if let Some(opener) = opener {
                assert_eq!(written(opener.join().unwrap().unwrap()).0, 3);
            }
            assert!(
                written(result.expect("a directory alias does not change the upload attempt")).1
            );
            assert_eq!(
                std::fs::read(real.join("nested/file.bin")).unwrap(),
                b"abcdef"
            );
        }
    }

    #[test]
    fn a_resumed_attempt_cannot_publish_bytes_from_an_already_admitted_old_chunk() {
        let dir = scratch();
        let target = dir.join("admitted-resume.bin");
        let first = chunk(&target, 0, b"abc", 9, None);
        write(&first).unwrap();
        let original_id = first.upload_id;
        let LocalDaemonResponse::KernelFileStat { stat } = stat(&StatKernelFileRequest {
            path: target.display().to_string(),
            with_sha256: false,
        })
        .unwrap() else {
            panic!("a stat response")
        };
        let mut original = chunk(&target, 3, b"OLD", 9, None);
        original.upload_id = original_id;
        let mut resumed = chunk(&target, 3, b"defghi", 9, None);
        resumed.upload_id = stat.partial_upload_id.unwrap();
        let (original_result, resumed_result) = std::thread::scope(|scope| {
            let pause = test_write_pause::pause(&partial_of(&target), original_id);
            let original = scope.spawn(move || write(&original));
            pause.wait_until_admitted();
            let (done, completed) = std::sync::mpsc::channel();
            let resumed = scope.spawn(move || {
                let result = write(&resumed);
                let _ = done.send(());
                result
            });
            // Before the fix the resumed writer can finish while the old one is admitted.
            // The fixed writer waits for that admission to finish before checking its offset.
            let _ = completed.recv_timeout(Duration::from_secs(1));
            drop(pause);
            (original.join().unwrap(), resumed.join().unwrap())
        });
        if !target.exists() {
            let mut last = chunk(&target, 6, b"ghi", 9, None);
            last.upload_id = original_id;
            write(&last).unwrap();
        }
        let bytes = std::fs::read(&target).unwrap();
        assert_eq!(
            bytes.len(),
            9,
            "a resumed upload must not install an old admitted append"
        );
        assert_eq!(bytes, b"abcOLDghi");
        assert!(
            original_result.is_ok(),
            "the admitted original chunk finishes first"
        );
        assert_eq!(code(resumed_result.unwrap_err()), "file_upload_changed");
    }

    #[test]
    fn a_fresh_opener_waits_for_an_older_hash_mismatch_cleanup() {
        let dir = scratch();
        let target = dir.join("hash-cleanup.bin");
        let first = chunk(&target, 0, b"abc", 6, Some("wrong"));
        write(&first).unwrap();
        let original_id = first.upload_id;
        let mut last = chunk(&target, 3, b"def", 6, Some("wrong"));
        last.upload_id = original_id;
        let mut fresh = chunk(&target, 0, b"xy", 4, None);
        fresh.upload_id = uuid::Uuid::new_v4();
        let fresh_id = fresh.upload_id;
        let (old_result, fresh_result, acknowledged_while_old_finishing) =
            std::thread::scope(|scope| {
                let pause = test_write_pause::before_publication(&partial_of(&target), original_id);
                let old = scope.spawn(move || write(&last));
                pause.wait_until_admitted();
                let (done, completed) = std::sync::mpsc::channel();
                let opener = scope.spawn(move || {
                    let result = write(&fresh);
                    let _ = done.send(());
                    result
                });
                let premature = completed.recv_timeout(Duration::from_secs(1)).is_ok();
                drop(pause);
                (old.join().unwrap(), opener.join().unwrap(), premature)
            });
        assert_eq!(code(old_result.unwrap_err()), "file_hash_mismatch");
        assert_eq!(written(fresh_result.unwrap()).0, 2);
        assert!(
            !acknowledged_while_old_finishing,
            "a fresh opener must wait until the older publication and cleanup settle"
        );
        assert_eq!(std::fs::read(partial_of(&target)).unwrap(), b"xy");
        let mut finish = chunk(&target, 2, b"zz", 4, None);
        finish.upload_id = fresh_id;
        assert!(written(write(&finish).unwrap()).1);
        assert_eq!(std::fs::read(&target).unwrap(), b"xyzz");
    }

    #[test]
    fn a_non_overwriting_opener_rechecks_the_destination_after_waiting_for_publication() {
        let dir = scratch();
        let target = dir.join("successful-publication.bin");
        let first = chunk(&target, 0, b"abc", 6, None);
        write(&first).unwrap();
        let mut last = chunk(&target, 3, b"def", 6, None);
        last.upload_id = first.upload_id;
        let mut fresh = chunk(&target, 0, b"xy", 4, None);
        fresh.upload_id = uuid::Uuid::new_v4();
        fresh.overwrite = false;
        let (published, refused) = std::thread::scope(|scope| {
            let publication =
                test_write_pause::before_publication(&partial_of(&target), first.upload_id);
            let older = scope.spawn(|| write(&last));
            publication.wait_until_admitted();
            let admission =
                test_write_pause::before_staging_lock(&partial_of(&target), fresh.upload_id);
            let opener = scope.spawn(|| write(&fresh));
            admission.wait_until_admitted();
            assert!(
                !target.exists(),
                "the fresh opener passed its first destination check"
            );
            drop(admission);
            drop(publication);
            (older.join().unwrap(), opener.join().unwrap())
        });
        assert!(written(published.unwrap()).1);
        assert_eq!(
            refused.err().map(code).as_deref(),
            Some("file_exists"),
            "a non-overwriting opener must refuse a destination published while it waited"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"abcdef");
        assert!(
            !partial_of(&target).exists(),
            "a refused opener must not leave staging bytes"
        );
    }

    #[test]
    fn a_fresh_windowed_upload_waits_for_its_opener_to_replace_stale_untrusted_staging() {
        use std::os::unix::fs::PermissionsExt;
        for stale_link in [true, false] {
            let dir = scratch();
            let target = dir.join("stale-name.bin");
            let partial = partial_of(&target);
            let untouched = dir.join("absent-target");
            if stale_link {
                std::os::unix::fs::symlink(&untouched, &partial).unwrap();
            } else {
                std::fs::write(&partial, b"old").unwrap();
                std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            let LocalDaemonResponse::KernelFileStat { stat } = stat(&StatKernelFileRequest {
                path: target.display().to_string(),
                with_sha256: false,
            })
            .unwrap() else {
                panic!("a stat response")
            };
            assert_eq!(
                stat.partial_size, None,
                "untrusted staging is not resumable"
            );
            assert_eq!(stat.partial_upload_id, None);
            let mut first = chunk(&target, 0, b"abc", 6, None);
            first.upload_id = uuid::Uuid::new_v4();
            let mut later = chunk(&target, 3, b"def", 6, None);
            later.upload_id = first.upload_id;
            let opener = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                write(&first)
            });
            let result = write(&later);
            let opened = opener.join().unwrap();
            assert_eq!(written(opened.unwrap()).0, 3);
            assert!(written(result.expect("a fresh attempt waits for its own private opener")).1);
            assert_eq!(std::fs::read(&target).unwrap(), b"abcdef");
            assert!(
                !untouched.exists(),
                "the stale symlink's target is never written"
            );
        }
    }

    // EA2-07: an upload resumes at the offset the target reports, and the file
    // appears only when it is complete and its hash matches.
    #[test]
    fn an_upload_resumes_where_it_stopped_and_appears_only_when_complete_and_verified() {
        let dir = scratch();
        let target = dir.join("bundle.bin");
        let whole: Vec<u8> = (0..300_u32).map(|i| (i % 251) as u8).collect();
        let sha = format!("{:x}", Sha256::digest(&whole));
        let (received, complete, _) =
            written(write(&chunk(&target, 0, &whole[..100], 300, Some(&sha))).unwrap());
        assert_eq!((received, complete), (100, false));
        assert!(
            !target.exists(),
            "an unfinished upload is not presented as the file"
        );
        let LocalDaemonResponse::KernelFileStat { stat } = stat(&StatKernelFileRequest {
            path: target.display().to_string(),
            with_sha256: false,
        })
        .unwrap() else {
            panic!()
        };
        assert_eq!((stat.exists, stat.partial_size), (false, Some(100)));
        assert_eq!(
            code(write(&chunk(&target, 50, &whole[50..150], 300, None)).unwrap_err()),
            "file_offset_mismatch"
        );
        let (received, complete, _) =
            written(write(&chunk(&target, 100, &whole[100..200], 300, Some(&sha))).unwrap());
        assert_eq!((received, complete), (200, false));
        let (received, complete, hash) =
            written(write(&chunk(&target, 200, &whole[200..], 300, Some(&sha))).unwrap());
        assert_eq!(
            (received, complete, hash.as_deref()),
            (300, true, Some(sha.as_str()))
        );
        assert_eq!(std::fs::read(&target).unwrap(), whole);
        assert!(!partial_of(&target).exists());
    }

    #[test]
    fn a_wrong_hash_keeps_nothing_and_an_existing_file_needs_overwrite() {
        let dir = scratch();
        let target = dir.join("a.txt");
        let error = write(&chunk(&target, 0, b"hello", 5, Some(&"0".repeat(64)))).unwrap_err();
        assert_eq!(code(error), "file_hash_mismatch");
        assert!(!target.exists() && !partial_of(&target).exists());
        write(&chunk(&target, 0, b"hello", 5, None)).unwrap();
        assert_eq!(
            code(write(&chunk(&target, 0, b"again", 5, None)).unwrap_err()),
            "file_exists"
        );
        let mut replace = chunk(&target, 0, b"again", 5, None);
        replace.overwrite = true;
        write(&replace).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"again");
    }

    #[test]
    fn replacing_a_private_file_keeps_it_private_and_a_new_file_never_replaces() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch();
        let target = dir.join("credentials");
        std::fs::write(&target, b"old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut replace = chunk(&target, 0, b"new", 3, None);
        replace.overwrite = true;
        write(&replace).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Nobody else can read the bytes of an unfinished upload, and a new file stays private.
        let fresh = dir.join("fresh");
        write(&chunk(&fresh, 0, b"ab", 4, None)).unwrap();
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&partial_of(&fresh)), 0o600);
        write(&chunk(&fresh, 2, b"cd", 4, None)).unwrap();
        assert_eq!(mode(&fresh), 0o600);
        // Something appears at the path while the upload is unfinished: no chunk replaces it.
        let racing = dir.join("racing");
        write(&chunk(&racing, 0, b"ab", 4, None)).unwrap();
        std::fs::write(&racing, b"someone else").unwrap();
        assert_eq!(
            code(write(&chunk(&racing, 2, b"cd", 4, None)).unwrap_err()),
            "file_exists"
        );
        assert_eq!(std::fs::read(&racing).unwrap(), b"someone else");
    }

    #[test]
    fn reads_are_chunked_and_the_caps_are_typed_errors() {
        let dir = scratch();
        let file = dir.join("r.bin");
        std::fs::write(&file, b"0123456789").unwrap();
        let LocalDaemonResponse::KernelFileChunk {
            data_base64,
            eof,
            size,
            ..
        } = read(&ReadKernelFileRequest {
            path: file.display().to_string(),
            offset: 4,
            length: 4,
        })
        .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (STANDARD.decode(data_base64).unwrap(), eof, size),
            (b"4567".to_vec(), false, 10)
        );
        let LocalDaemonResponse::KernelFileChunk { eof, .. } = read(&ReadKernelFileRequest {
            path: file.display().to_string(),
            offset: 8,
            length: 100,
        })
        .unwrap() else {
            panic!()
        };
        assert!(eof);
        let too_big = ReadKernelFileRequest {
            path: file.display().to_string(),
            offset: 0,
            length: KERNEL_FILE_MAX_CHUNK_BYTES + 1,
        };
        assert_eq!(code(read(&too_big).unwrap_err()), "file_chunk_too_large");
        let overflow = chunk(&dir.join("h"), u64::MAX, b"x", u64::MAX, None);
        assert_eq!(code(write(&overflow).unwrap_err()), "file_offset_mismatch");
        let missing = ReadKernelFileRequest {
            path: dir.join("nope").display().to_string(),
            offset: 0,
            length: 1,
        };
        assert_eq!(code(read(&missing).unwrap_err()), "file_not_found");
        let relative = ReadKernelFileRequest {
            path: "relative/file".into(),
            offset: 0,
            length: 1,
        };
        assert_eq!(code(read(&relative).unwrap_err()), "file_path_invalid");
        let directory = ReadKernelFileRequest {
            path: dir.display().to_string(),
            offset: 0,
            length: 1,
        };
        assert_eq!(code(read(&directory).unwrap_err()), "file_not_a_file");
    }

    // Chunks sent without waiting for each answer run on separate threads and may start in any order.
    #[test]
    fn a_chunk_that_starts_ahead_of_the_one_before_it_waits_for_it() {
        let dir = scratch();
        // The second target sits under folders that only the first chunk creates.
        for target in [dir.join("early.bin"), dir.join("new/nested/early.bin")] {
            let sha = format!("{:x}", Sha256::digest(b"abcdef"));
            let mut first = chunk(&target, 0, b"abc", 6, Some(&sha));
            first.upload_id = uuid::Uuid::new_v4();
            let mut second = chunk(&target, 3, b"def", 6, Some(&sha));
            second.upload_id = first.upload_id;
            let late = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                write(&first)
            });
            let outcome = written(write(&second).unwrap());
            assert_eq!(outcome.0, 6);
            assert!(outcome.1);
            assert_eq!(written(late.join().unwrap().unwrap()).0, 3);
            assert_eq!(std::fs::read(&target).unwrap(), b"abcdef");
        }
    }

    // On a slow uplink the chunk ahead can land seconds after the one behind it.
    #[test]
    fn a_chunk_waits_for_the_one_ahead_of_it_when_that_lands_seconds_later() {
        let dir = scratch();
        let target = dir.join("late.bin");
        let sha = format!("{:x}", Sha256::digest(b"abcdef"));
        let mut first = chunk(&target, 0, b"abc", 6, Some(&sha));
        first.upload_id = uuid::Uuid::new_v4();
        let mut second = chunk(&target, 3, b"def", 6, Some(&sha));
        second.upload_id = first.upload_id;
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2500));
            write(&first)
        });
        let outcome = written(write(&second).unwrap());
        assert_eq!(outcome.0, 6);
        assert_eq!(written(late.join().unwrap().unwrap()).0, 3);
        assert_eq!(std::fs::read(&target).unwrap(), b"abcdef");
    }

    // A request of exactly the cap is served whole; one byte more is refused, for reads and writes.
    #[test]
    fn a_request_of_exactly_the_chunk_cap_is_served_and_one_byte_more_is_refused() {
        let cap = KERNEL_FILE_MAX_CHUNK_BYTES as usize;
        let dir = scratch();
        let file = dir.join("cap.bin");
        let bytes = vec![7u8; cap + 1];
        std::fs::write(&file, &bytes).unwrap();
        let LocalDaemonResponse::KernelFileChunk { data_base64, .. } =
            read(&ReadKernelFileRequest {
                path: file.display().to_string(),
                offset: 0,
                length: cap as u64,
            })
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(STANDARD.decode(data_base64).unwrap().len(), cap);
        let target = dir.join("up.bin");
        let total = bytes.len() as u64;
        assert_eq!(
            written(write(&chunk(&target, 0, &bytes[..cap], total, None)).unwrap()),
            (cap as u64, false, None)
        );
        assert_eq!(
            code(write(&chunk(&target, cap as u64, &bytes, total, None)).unwrap_err()),
            "file_chunk_too_large"
        );
    }

    // EA2-07 review: the staging name is predictable, so another user of a shared
    // directory can plant something at it before the upload starts.
    #[test]
    fn a_planted_staging_symlink_is_replaced_and_its_target_left_alone() {
        let dir = scratch();
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"private").unwrap();
        let target = dir.join("upload.bin");
        std::os::unix::fs::symlink(&victim, partial_of(&target)).unwrap();
        let bytes = b"fresh";
        let sha = format!("{:x}", Sha256::digest(bytes));
        write(&chunk(&target, 0, bytes, bytes.len() as u64, Some(&sha))).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"private");
        assert_eq!(std::fs::read(&target).unwrap(), bytes);
    }

    // EA2-45 review: another user can replace the staging name after the last chunk was written
    // and before it is hashed, permissioned and installed.
    #[test]
    fn a_staging_name_swapped_after_the_last_write_changes_nothing() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        for overwrite in [true, false] {
            let dir = scratch();
            let victim = dir.join("victim.txt");
            std::fs::write(&victim, b"private").unwrap();
            std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o600)).unwrap();
            let target = dir.join("upload.bin");
            if overwrite {
                std::fs::write(&target, b"old").unwrap();
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            let partial = partial_of(&target);
            let mut file = open_staging(&partial, &target, 0, None).unwrap();
            file.write_all(b"fresh").unwrap();
            std::fs::remove_file(&partial).unwrap();
            std::os::unix::fs::symlink(&victim, &partial).unwrap();
            let error = publish(&file, &partial, &target, None, overwrite, None).unwrap_err();
            assert_eq!(code(error), "file_staging_untrusted");
            assert_eq!(mode(&victim), 0o600);
            assert_eq!(std::fs::read(&victim).unwrap(), b"private");
            assert_eq!(target.exists(), overwrite);
            if overwrite {
                assert_eq!(std::fs::read(&target).unwrap(), b"old");
            }
        }
    }

    // Review (r12 f12 G1): a swap that wins the race between the name check and the rename must
    // not cost the file being replaced.
    #[test]
    fn a_swap_that_wins_the_race_to_replace_puts_the_original_back() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch();
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"private").unwrap();
        let target = dir.join("upload.bin");
        std::fs::write(&target, b"old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let partial = partial_of(&target);
        let mut file = open_staging(&partial, &target, 0, None).unwrap();
        file.write_all(b"fresh").unwrap();
        std::fs::remove_file(&partial).unwrap();
        std::os::unix::fs::symlink(&victim, &partial).unwrap();
        let error = replace(&file, &partial, &target).unwrap_err();
        assert_eq!(code(error), "file_staging_untrusted");
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(!std::fs::symlink_metadata(&target).unwrap().is_symlink());
        assert_eq!(std::fs::read(&victim).unwrap(), b"private");
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains(".chariox-previous")
            })
            .count();
        assert_eq!(leftovers, 0);
        // The unraced path installs the new bytes and leaves no backup behind.
        let partial = partial_of(&target);
        std::fs::remove_file(&partial).ok();
        let mut file = open_staging(&partial, &target, 0, None).unwrap();
        file.write_all(b"fresh").unwrap();
        replace(&file, &partial, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"fresh");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[test]
    fn a_continued_upload_refuses_a_staging_file_that_is_not_the_private_one_it_made() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch();
        let target = dir.join("upload.bin");
        write(&chunk(&target, 0, b"abc", 6, None)).unwrap();
        let partial = partial_of(&target);
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = write(&chunk(&target, 3, b"def", 6, None)).unwrap_err();
        assert!(!error.to_string().contains(PARTIAL_SUFFIX));
        assert_eq!(code(error), "file_staging_untrusted");
        std::fs::remove_file(&partial).unwrap();
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"abc").unwrap();
        std::os::unix::fs::symlink(&victim, &partial).unwrap();
        let error = write(&chunk(&target, 3, b"def", 6, None)).unwrap_err();
        assert!(!error.to_string().contains(PARTIAL_SUFFIX));
        assert_eq!(code(error), "file_staging_untrusted");
        assert_eq!(std::fs::read(&victim).unwrap(), b"abc");
    }

    #[test]
    fn stat_hashes_on_request_and_a_listing_is_sorted() {
        let dir = scratch();
        std::fs::write(dir.join("b.txt"), b"abc").unwrap();
        std::fs::create_dir(dir.join("a-dir")).unwrap();
        let LocalDaemonResponse::KernelFileStat { stat } = stat(&StatKernelFileRequest {
            path: dir.join("b.txt").display().to_string(),
            with_sha256: true,
        })
        .unwrap() else {
            panic!()
        };
        assert_eq!(
            stat.sha256.as_deref(),
            Some(format!("{:x}", Sha256::digest(b"abc")).as_str())
        );
        let LocalDaemonResponse::KernelDirectoryListed {
            entries, truncated, ..
        } = list(&ListKernelDirectoryRequest {
            path: dir.display().to_string(),
            offset: 0,
        })
        .unwrap()
        else {
            panic!()
        };
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!((names, truncated), (vec!["a-dir", "b.txt"], false));
        assert_eq!(entries[0].kind, KernelFileKind::Directory);
    }

    // The window opens a link as what it points to; a transfer still sees the link (kind) and skips it.
    #[test]
    fn a_link_lists_as_a_link_that_says_what_it_points_to() {
        let dir = scratch();
        std::fs::write(dir.join("file.txt"), b"abc").unwrap();
        std::fs::create_dir(dir.join("folder")).unwrap();
        std::os::unix::fs::symlink(dir.join("folder"), dir.join("to-folder")).unwrap();
        std::os::unix::fs::symlink(dir.join("file.txt"), dir.join("to-file")).unwrap();
        std::os::unix::fs::symlink(dir.join("nothing"), dir.join("to-nothing")).unwrap();
        let LocalDaemonResponse::KernelDirectoryListed { entries, .. } =
            list(&ListKernelDirectoryRequest {
                path: dir.display().to_string(),
                offset: 0,
            })
            .unwrap()
        else {
            panic!()
        };
        let shown: Vec<_> = entries
            .iter()
            .map(|entry| {
                let json = serde_json::to_value(entry).unwrap();
                (
                    entry.name.clone(),
                    json["kind"].as_str().unwrap().to_owned(),
                    json["target_kind"].as_str().map(str::to_owned),
                )
            })
            .collect();
        let row = |name: &str, kind: &str, target: Option<&str>| {
            (name.to_owned(), kind.to_owned(), target.map(str::to_owned))
        };
        assert_eq!(
            shown,
            vec![
                row("folder", "directory", None),
                row("to-folder", "symlink", Some("directory")),
                row("file.txt", "file", None),
                row("to-file", "symlink", Some("file")),
                row("to-nothing", "symlink", None),
            ]
        );
    }

    #[test]
    fn row357_files_larger_than_2_gib_stat_read_write_and_resume_without_cap() {
        use std::os::unix::fs::OpenOptionsExt;
        const THREE_GIB: u64 = 3 * 1024 * 1024 * 1024;
        const TAIL: &[u8] = b"0123456789abcdef";
        const PREFIX_LEN: u64 = THREE_GIB - TAIL.len() as u64;

        let dir = scratch();

        // 1. Fresh write announcing total_size = 3 GiB must be accepted (no 2 GiB cap).
        let fresh_target = dir.join("fresh-3gib.bin");
        let fresh_first = chunk(&fresh_target, 0, b"start", THREE_GIB, None);
        assert_eq!(written(write(&fresh_first).unwrap()), (5, false, None));

        // 2. Resume past 2 GiB: stage a sparse (3 GiB - 16) partial, stat its prefix sha256,
        //    write the final 16 bytes with full-file sha256 verification, and read past 2 GiB.
        let target = dir.join("resumed-3gib.bin");
        let partial = partial_of(&target);
        {
            let file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&partial)
                .unwrap();
            file.set_len(PREFIX_LEN).unwrap();
        }
        let LocalDaemonResponse::KernelFileStat { stat: target_stat } =
            stat(&StatKernelFileRequest {
                path: target.display().to_string(),
                with_sha256: false,
            })
            .unwrap()
        else {
            panic!("expected KernelFileStat");
        };
        assert_eq!(target_stat.partial_size, Some(PREFIX_LEN));
        let upload_id = target_stat
            .partial_upload_id
            .expect("resumable partial_upload_id");

        // Compute expected prefix and full hashes of (PREFIX_LEN zero bytes + TAIL).
        let mut hasher = Sha256::new();
        let zeros = vec![0_u8; 256 * 1024];
        let mut remaining = PREFIX_LEN;
        while remaining > 0 {
            let take = remaining.min(zeros.len() as u64) as usize;
            hasher.update(&zeros[..take]);
            remaining -= take as u64;
        }
        let expected_prefix_sha = format!("{:x}", hasher.clone().finalize());
        hasher.update(TAIL);
        let expected_full_sha = format!("{:x}", hasher.finalize());

        // Stat with_sha256 on > 2 GiB partial must succeed.
        let LocalDaemonResponse::KernelFileStat { stat: partial_stat } =
            stat(&StatKernelFileRequest {
                path: partial.display().to_string(),
                with_sha256: true,
            })
            .unwrap()
        else {
            panic!("expected KernelFileStat for partial");
        };
        assert_eq!(partial_stat.size, Some(PREFIX_LEN));
        assert_eq!(
            partial_stat.sha256.as_deref(),
            Some(expected_prefix_sha.as_str())
        );

        // Final chunk past 2 GiB publishes and verifies whole-file SHA-256.
        let mut final_chunk = chunk(
            &target,
            PREFIX_LEN,
            TAIL,
            THREE_GIB,
            Some(&expected_full_sha),
        );
        final_chunk.upload_id = upload_id;
        assert_eq!(
            written(write(&final_chunk).unwrap()),
            (THREE_GIB, true, Some(expected_full_sha))
        );
        assert!(!partial.exists());

        // Read past 2 GiB must succeed.
        let LocalDaemonResponse::KernelFileChunk {
            data_base64,
            offset,
            size,
            eof,
            ..
        } = read(&ReadKernelFileRequest {
            path: target.display().to_string(),
            offset: PREFIX_LEN,
            length: TAIL.len() as u64,
        })
        .unwrap()
        else {
            panic!("expected KernelFileChunk");
        };
        assert_eq!(
            (STANDARD.decode(data_base64).unwrap(), offset, size, eof),
            (TAIL.to_vec(), PREFIX_LEN, THREE_GIB, true)
        );
    }

    #[test]
    fn row357_incremental_upload_digest_matches_disk_and_resumes_after_forget() {
        let dir = scratch();

        // 1. Fresh multi-chunk upload hashes incrementally and matches disk SHA-256.
        let fresh = dir.join("fresh.bin");
        let payload = b"first-chunk-second-chunk-final";
        let expected = format!("{:x}", Sha256::digest(payload));
        let first = chunk(
            &fresh,
            0,
            &payload[..12],
            payload.len() as u64,
            Some(&expected),
        );
        let id = first.upload_id;
        assert_eq!(written(write(&first).unwrap()), (12, false, None));
        let mut second = chunk(
            &fresh,
            12,
            &payload[12..25],
            payload.len() as u64,
            Some(&expected),
        );
        second.upload_id = id;
        assert_eq!(written(write(&second).unwrap()), (25, false, None));
        let mut last = chunk(
            &fresh,
            25,
            &payload[25..],
            payload.len() as u64,
            Some(&expected),
        );
        last.upload_id = id;
        assert_eq!(
            written(write(&last).unwrap()),
            (payload.len() as u64, true, Some(expected.clone()))
        );
        assert_eq!(sha256_of(&fresh).unwrap(), expected);

        // 2. Empty file hashes incrementally to SHA-256("").
        let empty = dir.join("empty.bin");
        let empty_sha = format!("{:x}", Sha256::digest(b""));
        let empty_req = chunk(&empty, 0, b"", 0, Some(&empty_sha));
        assert_eq!(
            written(write(&empty_req).unwrap()),
            (0, true, Some(empty_sha.clone()))
        );
        assert_eq!(sha256_of(&empty).unwrap(), empty_sha);

        // 3. After an in-memory reset (restart), resume falls back to whole-file disk hash.
        let resumed = dir.join("resumed.bin");
        let part1 = chunk(
            &resumed,
            0,
            &payload[..12],
            payload.len() as u64,
            Some(&expected),
        );
        assert_eq!(written(write(&part1).unwrap()), (12, false, None));
        upload_attempts::forget(&partial_of(&resumed), Some(part1.upload_id));
        let LocalDaemonResponse::KernelFileStat { stat: resumed_stat } =
            stat(&StatKernelFileRequest {
                path: resumed.display().to_string(),
                with_sha256: false,
            })
            .unwrap()
        else {
            panic!("expected KernelFileStat");
        };
        let resumed_id = resumed_stat.partial_upload_id.unwrap();
        let mut part2 = chunk(
            &resumed,
            12,
            &payload[12..],
            payload.len() as u64,
            Some(&expected),
        );
        part2.upload_id = resumed_id;
        assert_eq!(
            written(write(&part2).unwrap()),
            (payload.len() as u64, true, Some(expected.clone()))
        );
        assert_eq!(sha256_of(&resumed).unwrap(), expected);

        // 4. Refused overwrite keeps staged bytes and incremental digest intact for retry.
        let existing = dir.join("existing.bin");
        std::fs::write(&existing, b"old").unwrap();
        let mut staged_only = chunk(
            &existing,
            0,
            &payload[..12],
            payload.len() as u64,
            Some(&expected),
        );
        staged_only.overwrite = true;
        let blocked_id = staged_only.upload_id;
        assert_eq!(written(write(&staged_only).unwrap()), (12, false, None));
        let mut finish_no_overwrite = chunk(
            &existing,
            12,
            &payload[12..],
            payload.len() as u64,
            Some(&expected),
        );
        finish_no_overwrite.upload_id = blocked_id;
        assert_eq!(
            code(write(&finish_no_overwrite).unwrap_err()),
            "file_exists"
        );
        let mut finish_overwrite = chunk(
            &existing,
            12,
            &payload[12..],
            payload.len() as u64,
            Some(&expected),
        );
        finish_overwrite.upload_id = blocked_id;
        finish_overwrite.overwrite = true;
        assert_eq!(
            written(write(&finish_overwrite).unwrap()),
            (payload.len() as u64, true, Some(expected.clone()))
        );
        assert_eq!(std::fs::read(&existing).unwrap(), payload);
    }

    #[test]
    fn row2120_listing_orders_folders_first_and_numbered_names_naturally() {
        let dir = scratch();
        for name in ["dir-10", "dir-2", "dir-1", "Alpha", "zeta"] {
            std::fs::create_dir(dir.join(name)).unwrap();
        }
        for name in [
            "file-1",
            "file-2",
            "file-10",
            "file-100",
            "file-1000",
            "file-1001",
            "file-01",
            "file-1-a",
            "file-01-b",
            "A.txt",
            "a.txt",
            ".hidden",
            "IMG_9.JPG",
            "img_10.jpg",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::os::unix::fs::symlink(dir.join("dir-1"), dir.join("to-folder")).unwrap();
        std::os::unix::fs::symlink(dir.join("file-1"), dir.join("to-file")).unwrap();
        std::os::unix::fs::symlink(dir.join("missing"), dir.join("to-nothing")).unwrap();

        let LocalDaemonResponse::KernelDirectoryListed {
            entries, truncated, ..
        } = list(&ListKernelDirectoryRequest {
            path: dir.display().to_string(),
            offset: 0,
        })
        .unwrap()
        else {
            panic!("expected KernelDirectoryListed");
        };
        assert!(!truncated);
        let names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Alpha",
                "dir-1",
                "dir-2",
                "dir-10",
                "to-folder",
                "zeta",
                ".hidden",
                "A.txt",
                "a.txt",
                "file-01",
                "file-1",
                "file-1-a",
                "file-01-b",
                "file-2",
                "file-10",
                "file-100",
                "file-1000",
                "file-1001",
                "IMG_9.JPG",
                "img_10.jpg",
                "to-file",
                "to-nothing",
            ]
        );
    }

    #[test]
    fn row2120_paginated_listing_joins_parts_in_natural_order() {
        let dir = scratch();
        std::fs::create_dir(dir.join("zzz-folder")).unwrap();
        for n in 1..=2005 {
            std::fs::write(dir.join(format!("file-{n}")), b"").unwrap();
        }

        let LocalDaemonResponse::KernelDirectoryListed {
            entries: first_page,
            truncated: first_truncated,
            ..
        } = list(&ListKernelDirectoryRequest {
            path: dir.display().to_string(),
            offset: 0,
        })
        .unwrap()
        else {
            panic!("expected first KernelDirectoryListed page");
        };
        assert!(first_truncated);
        assert_eq!(first_page.len(), MAX_DIRECTORY_ENTRIES);

        let LocalDaemonResponse::KernelDirectoryListed {
            entries: second_page,
            truncated: second_truncated,
            ..
        } = list(&ListKernelDirectoryRequest {
            path: dir.display().to_string(),
            offset: first_page.len() as u64,
        })
        .unwrap()
        else {
            panic!("expected second KernelDirectoryListed page");
        };
        assert!(!second_truncated);
        assert_eq!(second_page.len(), 6);

        let mut combined: Vec<String> = first_page
            .into_iter()
            .chain(second_page)
            .map(|entry| entry.name)
            .collect();
        let mut expected = Vec::with_capacity(2006);
        expected.push("zzz-folder".to_string());
        for n in 1..=2005 {
            expected.push(format!("file-{n}"));
        }
        assert_eq!(combined, expected);
        // Verify second page carries the tail entries in natural order, not lexicographic leftovers.
        assert_eq!(
            combined.split_off(MAX_DIRECTORY_ENTRIES),
            vec![
                "file-2000",
                "file-2001",
                "file-2002",
                "file-2003",
                "file-2004",
                "file-2005",
            ]
        );
    }

    #[test]
    fn row2120_natural_name_order_is_total_and_handles_huge_numbers_and_unicode() {
        let mut names = vec![
            "file-100000000000000000000000000000000000000010",
            "file-100000000000000000000000000000000000000002",
            "file-00",
            "file-0",
            "file-01",
            "file-1",
            "file-2",
            "file-10",
            "Ä-2",
            "ä-10",
            "a-1",
            "A-1",
            ".dot",
            "0-zero",
        ];
        names.sort_by(|a, b| compare_names_natural(a, b));
        assert_eq!(
            names,
            vec![
                ".dot",
                "0-zero",
                "A-1",
                "a-1",
                "file-0",
                "file-00",
                "file-01",
                "file-1",
                "file-2",
                "file-10",
                "file-100000000000000000000000000000000000000002",
                "file-100000000000000000000000000000000000000010",
                "Ä-2",
                "ä-10",
            ]
        );
        // Verify strict total order axioms (reflexive, antisymmetric, transitive) across all triples.
        for (i, a) in names.iter().enumerate() {
            assert_eq!(compare_names_natural(a, a), std::cmp::Ordering::Equal);
            for (j, b) in names.iter().enumerate() {
                assert_eq!(
                    compare_names_natural(a, b),
                    i.cmp(&j),
                    "expected {a:?} vs {b:?} to match sorted indices ({i}, {j})"
                );
            }
        }
    }
}
