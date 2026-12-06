//! A private, empty working directory for a metadata-only utility run, which must not see any source.
use crate::error::DaemonError;
use crate::project_environment::environment_error;
use std::path::{Path, PathBuf};

pub(super) struct MetadataUtilityScratch(pub(super) PathBuf);

impl MetadataUtilityScratch {
    pub(super) fn new(root: &Path) -> Result<Self, DaemonError> {
        let mut root_builder = std::fs::DirBuilder::new();
        root_builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            root_builder.mode(0o700);
        }
        root_builder
            .create(root)
            .map_err(|_| environment_error("the utility state root is unavailable"))?;
        crate::agent_temp::ensure_private_directory(root)
            .map_err(|_| environment_error("the utility state root could not be secured"))?;
        let path = root.join(format!("metadata-utility-{}", rand::random::<u64>()));
        let mut scratch_builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            scratch_builder.mode(0o700);
        }
        scratch_builder
            .create(&path)
            .map_err(|_| environment_error("the utility scratch directory is unavailable"))?;
        Ok(Self(path))
    }
}

impl Drop for MetadataUtilityScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn metadata_utility_scratch_creates_private_0700_root_and_scratch() {
        let temp = crate::test_temp_dir::TestTempDir::new("metadata-utility-scratch-mode");
        let root = temp.path().join("utility-state/nested");
        let scratch = MetadataUtilityScratch::new(&root).expect("scratch should create");
        assert_eq!(
            std::fs::symlink_metadata(&root)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::symlink_metadata(&scratch.0)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
