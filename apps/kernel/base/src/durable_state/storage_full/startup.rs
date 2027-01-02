// SPDX-License-Identifier: AGPL-3.0-only

//! Opening the listener and SQLite needs writable blocks before the normal
//! disk probe or any Room can run. Spend only a file we created for that boot.
use std::io::{Read, Write};
use std::path::Path;

pub const RESUME_BYTES: u64 = super::PROBE_MIN_AVAILABLE_BYTES;
const BYTES: u64 = 4 * 1024 * 1024;
const MARK: &[u8] = b"Chariox startup reserve\n";

pub fn prepare() {
    let dir = crate::config::default_state_dir();
    if let Ok(available) = fs2::available_space(&dir) {
        if let Err(error) = maintain(&dir, available) {
            tracing::warn!(%error, "could not prepare startup space");
        }
    }
}

fn maintain(dir: &Path, available: u64) -> std::io::Result<()> {
    let path = dir.join(".startup-reserve");
    if available < BYTES {
        let Ok(meta) = path.symlink_metadata() else {
            return Ok(());
        };
        if !meta.is_file() || meta.len() > BYTES {
            return Ok(());
        }
        let mut marker = vec![0; MARK.len()];
        std::fs::File::open(&path)?.read_exact(&mut marker)?;
        if marker == MARK {
            std::fs::remove_file(path)?;
        }
    } else if available >= super::PROBE_MIN_AVAILABLE_BYTES + BYTES && !path.exists() {
        let mut file = std::fs::File::create_new(path)?;
        file.write_all(MARK)?;
        // Some filesystems reject fallocate or compress zero-filled files.
        if fs2::FileExt::allocate(&file, BYTES).is_err() {
            file.write_all(&vec![0; BYTES as usize - MARK.len()])?;
        }
        file.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn row2628_boot_uses_only_its_own_reserve() {
        let temp = crate::test_support::TestTempDir::new("disk-full-boot");
        let dir = temp.path();
        let path = dir.join(".startup-reserve");
        maintain(dir, 128 * BYTES).unwrap();
        assert_eq!(path.metadata().unwrap().len(), BYTES);
        maintain(dir, 0).unwrap();
        assert!(!path.exists());
        // The reserve can run out of space while being created.
        std::fs::write(&path, MARK).unwrap();
        maintain(dir, 128 * BYTES).unwrap();
        assert_eq!(path.metadata().unwrap().len(), BYTES);
        maintain(dir, 0).unwrap();
        assert!(!path.exists());
        std::fs::write(&path, [1; 100]).unwrap();
        maintain(dir, 0).unwrap();
        assert!(path.exists());
    }
}
