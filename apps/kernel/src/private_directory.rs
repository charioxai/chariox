//! Row 1028: the kernel never changes the mode of a directory it did not create in that same
//! call. A kernel that set every directory it used to mode 700 did that to `/` and took its
//! machine down, so a private directory gets its mode when it is created and at no other time.
use std::path::Path;

/// Creates `directory` and every missing parent owner-only (mode 700). Directories that are
/// already there, on the way or the directory itself, keep their mode: the kernel never changes a
/// directory it did not create (row 1028).
pub(crate) fn create(directory: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::TestTempDir;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn an_existing_directory_keeps_its_mode() {
        let root = TestTempDir::new("private-directory-existing");
        let existing = root.join("existing");
        std::fs::create_dir(&existing).unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();

        create(&existing).unwrap();

        assert_eq!(mode(&existing), 0o755);
    }

    #[test]
    fn every_missing_directory_is_created_owner_only_below_an_untouched_parent() {
        let root = TestTempDir::new("private-directory-missing");
        let existing = root.join("existing");
        std::fs::create_dir(&existing).unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();

        create(&existing.join("first/second/third")).unwrap();

        assert_eq!(mode(&existing), 0o755);
        for created in ["first", "first/second", "first/second/third"] {
            assert_eq!(mode(&existing.join(created)), 0o700, "{created}");
        }
    }
}
