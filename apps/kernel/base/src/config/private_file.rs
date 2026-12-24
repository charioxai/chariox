use std::fs;
use std::io;
use std::path::Path;

#[cfg(all(not(windows), not(unix)))]
use std::fs::OpenOptions;
#[cfg(all(not(windows), not(unix)))]
use std::io::Write;
#[cfg(all(not(windows), not(unix)))]
use std::path::PathBuf;

#[cfg(all(not(windows), not(unix)))]
use rand::RngCore;

#[cfg(unix)]
#[path = "private_file_unix.rs"]
mod unix;
#[cfg(all(any(test, feature = "test-support"), unix))]
use std::os::unix::fs::PermissionsExt;

/// An Err from the typed entry means the candidate was never published.
/// Published-but-unsynced is a committed result that callers must reconcile explicitly.
#[derive(Debug)]
#[must_use = "a published candidate must be reflected in live state even if directory sync failed"]
pub enum PrivateFilePublication {
    Durable,
    PublishedDurabilityUnconfirmed { source: io::Error },
}

impl PrivateFilePublication {
    pub fn require_durable(self) -> io::Result<()> {
        match self {
            Self::Durable => Ok(()),
            Self::PublishedDurabilityUnconfirmed { source } => Err(source),
        }
    }
}

pub fn write_private_file_publication(
    path: &Path,
    contents: &[u8],
) -> io::Result<PrivateFilePublication> {
    #[cfg(unix)]
    {
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "private file has no parent")
        })?;
        fs::create_dir_all(parent)?;
        unix::publish(path, parent, contents)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, contents);
        // The ordinary Windows writer is in-place and cannot promise an unpublished Err.
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "atomic no-ask settings publication requires the Unix private-file writer",
        ))
    }
}

#[cfg(all(any(test, feature = "test-support"), unix))]
pub fn write_private_file_with_directory_sync_error(
    path: &Path,
    contents: &[u8],
) -> io::Result<PrivateFilePublication> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    unix::publish_with_directory_sync_error(path, parent, contents)
}

pub fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "private file has no parent"))?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        unix::write(path, parent, contents)
    }
    #[cfg(not(unix))]
    {
        write_private_file_platform(path, parent, contents)
    }
}

#[cfg(windows)]
fn write_private_file_platform(path: &Path, _parent: &Path, contents: &[u8]) -> io::Result<()> {
    // Preserve the prior replace behavior on Windows. Managed kernels run on Linux;
    // Windows does not support Unix rename-overwrite or directory fsync semantics.
    fs::write(path, contents)
}

#[cfg(all(not(windows), not(unix)))]
fn write_private_file_platform(path: &Path, parent: &Path, contents: &[u8]) -> io::Result<()> {
    let temporary = temporary_path(path);
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        #[cfg(unix)]
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(all(not(windows), not(unix)))]
fn temporary_path(path: &Path) -> PathBuf {
    let mut suffix = [0_u8; 8];
    rand::thread_rng().fill_bytes(&mut suffix);
    let suffix = suffix
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("private");
    path.with_file_name(format!(".{name}.{suffix}.tmp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_file_replaces_atomically_with_private_permissions() {
        let root = std::env::temp_dir().join(format!(
            "chariox-private-file-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("nested").join("secret.json");
        write_private_file(&path, b"first").expect("first private write");
        write_private_file(&path, b"second").expect("replacement private write");
        assert_eq!(fs::read(&path).expect("read private file"), b"second");
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&path)
                .expect("private metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let leftovers = fs::read_dir(path.parent().expect("private parent"))
            .expect("list private parent")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(root);
    }
}
