use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Set to keep test directories for debugging; isolated tests forward it to their child.
pub const KEEP_VARIABLE: &str = "CHARIOX_KEEP_TEST_TEMP";

/// Removes a test's directory, or keeps it and says where when `KEEP_VARIABLE` is set.
/// Returns whether it was removed.
pub fn remove_or_keep(path: &Path) -> bool {
    if std::env::var_os(KEEP_VARIABLE).is_none() {
        return match remove_test_tree(path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "could not remove test directory {}: {error}",
                    path.display()
                );
                false
            }
        };
    }
    // Written past the test harness's output capture, which hides passing tests.
    let _ = writeln!(std::io::stderr(), "kept test directory {}", path.display());
    false
}

// Apps releases seal their directories. Keep traversal, mode changes and
// removal relative to the same opened directories while tearing the test down.
#[cfg(unix)]
fn remove_test_tree(path: &Path) -> std::io::Result<()> {
    use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
    use std::ffi::{CStr, CString};
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt;

    fn remove_entry(parent: &OwnedFd, name: &CStr) -> std::io::Result<()> {
        let entry = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(entry.st_mode) != FileType::Directory {
            fs::unlinkat(parent, name, AtFlags::empty())?;
            return Ok(());
        }
        let directory = fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let opened = fs::fstat(&directory)?;
        if entry.st_dev != opened.st_dev || entry.st_ino != opened.st_ino {
            return Err(std::io::Error::other(
                "test directory changed before teardown",
            ));
        }
        fs::fchmod(&directory, Mode::from_raw_mode(opened.st_mode) | Mode::WUSR)?;
        for entry in Dir::read_from(&directory)? {
            let entry = entry?;
            let child = entry.file_name();
            if child.to_bytes() != b"." && child.to_bytes() != b".." {
                remove_entry(&directory, child)?;
            }
        }
        let current = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if current.st_dev != opened.st_dev || current.st_ino != opened.st_ino {
            return Err(std::io::Error::other(
                "test directory changed during teardown",
            ));
        }
        fs::unlinkat(parent, name, AtFlags::REMOVEDIR)?;
        Ok(())
    }

    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "test path has no entry name",
        )
    })?;
    let name = CString::new(name.as_bytes())?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = fs::open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    remove_entry(&parent, &name)
}

#[cfg(not(unix))]
fn remove_test_tree(path: &Path) -> std::io::Result<()> {
    std::fs::remove_dir_all(path)
}

/// A directory one test owns. It is removed when the guard drops, whether the
/// test passes, fails or panics; `CHARIOX_KEEP_TEST_TEMP=1` keeps it for debugging.
#[derive(Debug, PartialEq, Eq)]
pub struct TestTempDir {
    path: PathBuf,
}

impl TestTempDir {
    /// Creates `<tmp>/chariox-tests/<label>-<pid>-<n>`.
    pub fn new(label: &str) -> Self {
        // macOS reaches its temporary root through /var -> /private/var, and
        // private storage rejects symlink ancestors.
        let root = std::fs::canonicalize(std::env::temp_dir())
            .expect("test temporary root must exist")
            .join("chariox-tests");
        let path = root.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed) + 1
        ));
        std::fs::create_dir_all(&path).expect("test temporary directory should be created");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Deref for TestTempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestTempDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        remove_or_keep(&self.path);
    }
}

#[cfg(any(test, feature = "test-support"))]
/// A file path inside a directory of its own, so the file and the journal files
/// a database writes beside it go together.
#[derive(Debug)]
pub struct TestTempFile {
    path: PathBuf,
    // Declared last: it is the owner of `path`.
    _dir: TestTempDir,
}

#[cfg(any(test, feature = "test-support"))]
impl TestTempFile {
    pub fn new(label: &str, file_name: &str) -> Self {
        let dir = TestTempDir::new(label);
        Self {
            path: dir.join(file_name),
            _dir: dir,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl std::ops::Deref for TestTempFile {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

#[cfg(any(test, feature = "test-support"))]
impl AsRef<Path> for TestTempFile {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

#[cfg(any(test, feature = "test-support"))]
/// A path the code under test names itself, under the system temporary
/// directory, so the test cannot place it inside a `TestTempDir`. Removed on
/// drop even when that code already removed it.
pub struct TestTempPath {
    path: PathBuf,
    remove_empty_parent: bool,
}

#[cfg(any(test, feature = "test-support"))]
impl TestTempPath {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            remove_empty_parent: false,
        }
    }

    /// For a path inside a directory the code under test shares between runs:
    /// that directory goes too once nothing else is left in it.
    pub fn in_shared_directory(path: PathBuf) -> Self {
        Self {
            path,
            remove_empty_parent: true,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for TestTempPath {
    fn drop(&mut self) {
        if !remove_or_keep(&self.path) {
            return;
        }
        if let Some(parent) = self.path.parent().filter(|_| self.remove_empty_parent) {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

#[cfg(all(test, unix))]
mod cleanup_tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn sealed_test_release_is_removed_without_following_an_external_link() {
        let owned = TestTempDir::new("sealed-test-release");
        let external = TestTempDir::new("retained-link-target");
        let release = owned.join("release");
        std::fs::create_dir(&release).unwrap();
        std::fs::write(release.join("payload"), b"owned release").unwrap();
        std::fs::write(external.join("retained"), b"unrelated data").unwrap();
        symlink(external.as_ref(), release.join("external")).unwrap();
        std::fs::set_permissions(&release, std::fs::Permissions::from_mode(0o500)).unwrap();
        std::fs::set_permissions(external.as_ref(), std::fs::Permissions::from_mode(0o500))
            .unwrap();

        assert!(remove_or_keep(owned.as_ref()));

        assert!(!owned.exists());
        assert_eq!(
            std::fs::read(external.join("retained")).unwrap(),
            b"unrelated data"
        );
        assert_eq!(
            std::fs::metadata(external.as_ref())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o500
        );
    }
}
