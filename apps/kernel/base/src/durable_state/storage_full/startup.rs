// SPDX-License-Identifier: AGPL-3.0-only

//! Opening the listener and SQLite needs writable blocks before the normal
//! disk probe or any Room can run. Spend only a file we created for that boot.
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub const RESUME_BYTES: u64 = super::PROBE_MIN_AVAILABLE_BYTES;
const BYTES: u64 = 4 * 1024 * 1024;
const MARK: &[u8] = b"Chariox startup reserve\n";

// Only the kernel executable spends this reserve. Its existing disk scan
// replaces the file when there is room again, even if no turn was in flight.
static NEEDS_RESERVE: AtomicBool = AtomicBool::new(false);

pub fn prepare() {
    NEEDS_RESERVE.store(true, Ordering::Release);
    let dir = crate::config::default_state_dir();
    if let Ok(available) = fs2::available_space(&dir) {
        if available < BYTES {
            if let Err(error) = maintain(&dir, available) {
                tracing::warn!(%error, "could not free startup space");
            }
        }
    }
}

pub fn replenish() {
    if !NEEDS_RESERVE.load(Ordering::Acquire) {
        return;
    }
    let dir = crate::config::default_state_dir();
    let Ok(available) = fs2::available_space(&dir) else {
        return;
    };
    if available >= RESUME_BYTES + BYTES {
        match maintain(&dir, available) {
            Ok(()) => NEEDS_RESERVE.store(false, Ordering::Release),
            Err(error) => tracing::warn!(%error, "could not prepare startup space"),
        }
    }
}

fn maintain(dir: &Path, available: u64) -> std::io::Result<()> {
    let path = dir.join(".startup-reserve");
    let existing = match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && (MARK.len() as u64..=BYTES).contains(&meta.len()) => {
            let mut marker = vec![0; MARK.len()];
            std::fs::File::open(&path)?.read_exact(&mut marker)?;
            if marker != MARK {
                return Ok(());
            }
            Some(meta.len())
        }
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if available < BYTES {
        if existing.is_some() {
            std::fs::remove_file(path)?;
        }
    } else if available >= RESUME_BYTES + BYTES && existing != Some(BYTES) {
        let mut file = if existing.is_some() {
            std::fs::File::options().write(true).open(path)?
        } else {
            std::fs::File::create_new(path)?
        };
        file.write_all(MARK)?;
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
