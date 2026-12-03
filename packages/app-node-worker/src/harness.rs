//! Materializes the bundled Node.js LTS host harness into a supervisor-owned
//! read-only directory (`0500` dir, `0400` script) cleaned up on Drop.
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub const HARNESS_SOURCE: &str = include_str!("../harness/worker-host.mjs");

pub struct HarnessFile {
    dir: PathBuf,
    path: PathBuf,
}

impl HarnessFile {
    pub fn materialize() -> io::Result<Self> {
        let base = std::fs::canonicalize(std::env::temp_dir())?;
        let dir = base.join(format!(
            "chariox-node-harness-{:032x}",
            rand::random::<u128>()
        ));
        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let path = dir.join("worker-host.mjs");
        let write_result = (|| -> io::Result<()> {
            let mut file = File::options().write(true).create_new(true).open(&path)?;
            file.write_all(HARNESS_SOURCE.as_bytes())?;
            file.sync_all()?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o400))?;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o500))?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
            let _ = fs::remove_dir_all(&dir);
            return Err(err);
        }
        Ok(Self { dir, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for HarnessFile {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700));
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_dir(&self.dir);
    }
}
