//! The person's files on this kernel: what the person document's asset
//! references name (docs/PROTOCOL.md, "Person assets"). Content-addressed by
//! sha256 and immutable, in the blob store under `<state>/person-assets/`
//! (`blobs/<aa>/<bb>/<sha256>`); an upload waits in `partial/<sha256>` until its
//! last chunk lands and its bytes hash to its address. A file enters only here,
//! so both limits are checked here and never in a merge.
//!
//! A kept file's modification time is the last time a live entry referred to
//! it (at first, when it arrived): each sweep moves it to now for every file
//! the document refers to and deletes the others once it is 30 days old.
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::blob_store::{self, BlobError};
use crate::error::DaemonError;
use crate::local::{
    PERSON_ASSETS_MAX_TOTAL_BYTES, PERSON_ASSET_CHUNK_BYTES, PERSON_ASSET_MAX_BYTES,
};
use crate::person_doc::is_sha256;

/// A file no live entry has referred to for this long is deleted, and so is an
/// upload nobody continued for this long.
pub(crate) const UNREFERENCED_KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long a chunk ahead of its upload waits for the chunks before it.
const TURN_WAIT: Duration = Duration::from_secs(10);
const MIB: u64 = 1024 * 1024;

pub(crate) const INVALID: &str = "person_asset_invalid";
pub(crate) const NOT_FOUND: &str = "person_asset_not_found";
pub(crate) const TOO_LARGE: &str = "person_asset_too_large";
pub(crate) const FULL: &str = "person_assets_full";
pub(crate) const CHUNK_TOO_LARGE: &str = "person_asset_chunk_too_large";
pub(crate) const OFFSET_MISMATCH: &str = "person_asset_offset_mismatch";
pub(crate) const HASH_MISMATCH: &str = "person_asset_hash_mismatch";
pub(crate) const STORE_FAILED: &str = "person_asset_store_failed";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AssetChunk {
    pub(crate) data: Vec<u8>,
    pub(crate) size: u64,
    pub(crate) eof: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AssetWritten {
    pub(crate) received: u64,
    pub(crate) complete: bool,
}

pub(crate) struct PersonAssetStore {
    root: PathBuf,
    /// Every upload's chunks land one at a time, and the sweep runs alone.
    uploads: Mutex<()>,
    /// Woken when a chunk lands, for a chunk waiting for its turn.
    landed: Condvar,
}

impl PersonAssetStore {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            uploads: Mutex::new(()),
            landed: Condvar::new(),
        }
    }

    pub(crate) fn read(&self, sha256: &str, offset: u64) -> Result<AssetChunk, DaemonError> {
        checked_address(sha256)?;
        let path = blob_store::blob_path(&self.root, sha256);
        let mut file = blob_store::open_regular(&path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                fail(
                    NOT_FOUND,
                    format!("This kernel does not hold the file {sha256}. Upload it with WritePersonAsset, or read it from another kernel of the person's."),
                )
            } else {
                store_failed("open", &error)
            }
        })?;
        let size = file
            .metadata()
            .map_err(|error| store_failed("inspect", &error))?
            .len();
        if offset > size {
            return Err(fail(
                INVALID,
                format!("The file {sha256} has {size} bytes; read from an offset up to {size}."),
            ));
        }
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| store_failed("read", &error))?;
        let mut data = Vec::new();
        file.take(PERSON_ASSET_CHUNK_BYTES)
            .read_to_end(&mut data)
            .map_err(|error| store_failed("read", &error))?;
        let eof = offset + data.len() as u64 >= size;
        Ok(AssetChunk { data, size, eof })
    }

    /// One chunk of the file `sha256` of `size` bytes. A chunk ahead of the
    /// bytes held waits up to `TURN_WAIT` for the chunks before it.
    pub(crate) fn write(
        &self,
        sha256: &str,
        size: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<AssetWritten, DaemonError> {
        checked_address(sha256)?;
        checked_chunk(size, offset, bytes.len() as u64)?;
        let blob = blob_store::blob_path(&self.root, sha256);
        let partial = self.root.join("partial").join(sha256);
        let deadline = Instant::now() + TURN_WAIT;
        let mut uploads = self.uploads.lock().expect("person asset uploads");
        let held = loop {
            if blob.exists() {
                return Ok(AssetWritten {
                    received: size,
                    complete: true,
                });
            }
            let held = partial_size(&partial)?;
            let left = deadline.saturating_duration_since(Instant::now());
            if offset <= held || left.is_zero() {
                break held;
            }
            uploads = self
                .landed
                .wait_timeout(uploads, left)
                .expect("person asset uploads")
                .0;
        };
        let end = offset + bytes.len() as u64;
        if offset < held && end <= held {
            return Ok(AssetWritten {
                received: held,
                complete: false,
            });
        }
        if offset != held {
            return Err(fail(
                OFFSET_MISMATCH,
                format!(
                    "This kernel has {held} bytes of the file {sha256}; continue at offset {held}."
                ),
            ));
        }
        if held == 0 {
            self.check_room(size)?;
        }
        append(&partial, bytes).map_err(|error| store_failed("write", &error))?;
        self.landed.notify_all();
        if end < size {
            return Ok(AssetWritten {
                received: end,
                complete: false,
            });
        }
        let kept = self.keep(sha256, size, &partial);
        // Kept or refused, the upload is over; a refused file starts again from offset 0.
        let _ = fs::remove_file(&partial);
        drop(uploads);
        kept.map(|()| AssetWritten {
            received: size,
            complete: true,
        })
    }

    /// The hashes of `referenced` this kernel does not hold, in order.
    pub(crate) fn missing(&self, referenced: &BTreeSet<String>) -> Vec<String> {
        referenced
            .iter()
            .filter(|sha256| !blob_store::blob_path(&self.root, sha256).exists())
            .cloned()
            .collect()
    }

    /// Marks every file in `referenced` as referred to at `now`, and deletes the
    /// files and unfinished uploads untouched for `UNREFERENCED_KEEP`. Answers
    /// the hashes of the deleted files.
    pub(crate) fn sweep(
        &self,
        referenced: &BTreeSet<String>,
        now: SystemTime,
    ) -> Result<Vec<String>, DaemonError> {
        let _uploads = self.uploads.lock().expect("person asset uploads");
        let failed = |error: io::Error| store_failed("sweep", &error);
        let expired = |path: &Path| -> io::Result<bool> {
            let modified = fs::symlink_metadata(path)?.modified()?;
            Ok(modified + UNREFERENCED_KEEP <= now)
        };
        let mut deleted = Vec::new();
        for (sha256, path) in self.blobs().map_err(failed)? {
            if referenced.contains(&sha256) {
                blob_store::open_regular(&path)
                    .and_then(|file| file.set_modified(now))
                    .map_err(failed)?;
            } else if expired(&path).map_err(failed)? {
                fs::remove_file(&path).map_err(failed)?;
                deleted.push(sha256);
            }
        }
        for path in entries(&self.root.join("partial")).map_err(failed)? {
            if expired(&path).map_err(failed)? {
                fs::remove_file(&path).map_err(failed)?;
            }
        }
        Ok(deleted)
    }

    /// Publishes the finished upload when its bytes hash to `sha256` and it
    /// still fits in the person's total.
    fn keep(&self, sha256: &str, size: u64, partial: &Path) -> Result<(), DaemonError> {
        self.check_room(size)?;
        let mut file =
            blob_store::open_regular(partial).map_err(|error| store_failed("open", &error))?;
        fs::create_dir_all(self.root.join("blobs"))
            .map_err(|error| store_failed("create", &error))?;
        match blob_store::store_open(&self.root, &mut file, PERSON_ASSET_MAX_BYTES, Some(sha256)) {
            Ok(_) => Ok(()),
            Err(BlobError::DigestMismatch { actual, size }) => Err(fail(
                HASH_MISMATCH,
                format!("The {size} bytes received hash to {actual}, not {sha256}, so this kernel kept none of them. Upload the file's own bytes again from offset 0."),
            )),
            Err(BlobError::Io { operation, error }) => Err(store_failed(operation, &error)),
        }
    }

    fn check_room(&self, size: u64) -> Result<(), DaemonError> {
        let held: u64 = self
            .blobs()
            .and_then(|blobs| {
                blobs
                    .iter()
                    .map(|(_, path)| fs::symlink_metadata(path).map(|metadata| metadata.len()))
                    .sum()
            })
            .map_err(|error| store_failed("measure", &error))?;
        if held + size <= PERSON_ASSETS_MAX_TOTAL_BYTES {
            return Ok(());
        }
        Err(fail(
            FULL,
            format!(
                "This kernel holds {held} bytes ({}) of the person's files; this {size}-byte file would make {} bytes ({}), over the limit of {PERSON_ASSETS_MAX_TOTAL_BYTES} bytes (2 GiB) for all of them. Delete themes or files no longer used; a file no theme refers to is deleted after 30 days.",
                mib(held),
                held + size,
                mib(held + size),
            ),
        ))
    }

    /// Every kept file, by its hash.
    fn blobs(&self) -> io::Result<Vec<(String, PathBuf)>> {
        let mut blobs = Vec::new();
        for first in entries(&self.root.join("blobs"))? {
            if !first.is_dir() {
                continue;
            }
            for second in entries(&first)? {
                for path in entries(&second)? {
                    let name = path.file_name().and_then(|name| name.to_str());
                    if let Some(sha256) = name.filter(|name| is_sha256(name)) {
                        blobs.push((sha256.to_owned(), path.clone()));
                    }
                }
            }
        }
        Ok(blobs)
    }
}

fn checked_address(sha256: &str) -> Result<(), DaemonError> {
    if is_sha256(sha256) {
        return Ok(());
    }
    Err(fail(
        INVALID,
        "sha256 is the file's sha256 as 64 lowercase hex digits, as in its asset reference.",
    ))
}

fn checked_chunk(size: u64, offset: u64, length: u64) -> Result<(), DaemonError> {
    if size > PERSON_ASSET_MAX_BYTES {
        return Err(fail(
            TOO_LARGE,
            format!(
                "A person's file may be at most {PERSON_ASSET_MAX_BYTES} bytes (64 MiB); this one is {size} bytes ({}).",
                mib(size)
            ),
        ));
    }
    if length > PERSON_ASSET_CHUNK_BYTES {
        return Err(fail(
            CHUNK_TOO_LARGE,
            format!(
                "Send at most {PERSON_ASSET_CHUNK_BYTES} bytes per chunk; this one has {length}."
            ),
        ));
    }
    if size == 0 || length == 0 || offset + length > size {
        return Err(fail(
            INVALID,
            format!("A chunk carries at least one byte of the file and ends within its {size} bytes; this one is {length} bytes at offset {offset}."),
        ));
    }
    Ok(())
}

fn partial_size(partial: &Path) -> Result<u64, DaemonError> {
    match fs::symlink_metadata(partial) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(store_failed("inspect", &error)),
    }
}

fn append(partial: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(partial.parent().expect("an upload has a folder"))?;
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file: File = options.open(partial)?;
    file.write_all(bytes)?;
    file.sync_data()
}

/// The paths in `folder`; none when it does not exist yet.
fn entries(folder: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read_dir(folder) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / MIB as f64)
}

fn fail(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

fn store_failed(operation: &str, error: &io::Error) -> DaemonError {
    fail(
        STORE_FAILED,
        format!("The person's file store could not {operation} a file ({error}); check the kernel's state directory and its free space, then retry."),
    )
}
