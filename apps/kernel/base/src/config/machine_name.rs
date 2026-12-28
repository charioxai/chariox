// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The name the owner gives a kernel. It belongs to that kernel alone, stored inside its own
//! `CHARIOX_HOME` keyed by `daemon_id`, so another kernel on the same computer keeps its own name
//! and a reset clears only the kernel that was reset.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::PathBuf;

#[cfg(any(test, feature = "test-support"))]
use super::paths::chariox_home_dir;
use super::paths::default_config_dir;
use super::private_file::write_private_file;
use super::DaemonConfig;
use crate::error::DaemonError;

const MAX_MACHINE_NAME_CHARS: usize = 64;

/// Tests may name a temporary folder or path prefix, so none of them reads or writes the real user's.
#[cfg(any(test, feature = "test-support"))]
pub const TEST_FILE_ENV: &str = "CHARIOX_TEST_MACHINE_NAME_FILE";

fn file_key(daemon_id: &str) -> String {
    let mut out = String::with_capacity(daemon_id.len());
    for byte in daemon_id.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' {
            out.push(byte as char);
        } else {
            let _ = write!(&mut out, "_{byte:02x}");
        }
    }
    if out.is_empty() {
        "_empty".to_string()
    } else {
        out
    }
}

fn file_for(daemon_id: &str) -> Option<PathBuf> {
    let key = file_key(daemon_id);
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        if let Some(home) = chariox_home_dir() {
            return Some(home.join("kernel-names").join(key));
        }
        if let Some(base) = std::env::var_os(TEST_FILE_ENV)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
        {
            let prefix = base
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .unwrap_or("machine-name");
            return Some(base.with_file_name(format!("{prefix}-{key}")));
        }
        return None;
    }
    Some(default_config_dir().join("kernel-names").join(key))
}

pub fn load(daemon_id: &str) -> Option<String> {
    let name = fs::read_to_string(file_for(daemon_id)?).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The one check of a chosen name, at the boundary: what is stored is what it returns.
pub fn validate(raw: &str) -> Result<String, DaemonError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(DaemonError::InvalidConfig {
            field: "machine_name",
            message:
                "the name is empty; type a name, or send no name to use the computer's own name",
        });
    }
    if name.chars().count() > MAX_MACHINE_NAME_CHARS {
        return Err(DaemonError::InvalidConfig {
            field: "machine_name",
            message: "the name is longer than 64 characters; use a shorter name",
        });
    }
    if name.chars().any(char::is_control) {
        return Err(DaemonError::InvalidConfig {
            field: "machine_name",
            message: "the name has a line break or other control character; type it on one line",
        });
    }
    Ok(name.to_string())
}

pub fn save(daemon_id: &str, name: Option<&str>) -> Result<Option<String>, DaemonError> {
    let name = name.map(validate).transpose()?;
    let Some(path) = file_for(daemon_id) else {
        return Ok(name);
    };
    let saved = match name.as_deref() {
        Some(value) => write_private_file(&path, value.as_bytes()),
        None => match fs::remove_file(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
    };
    saved.map_err(|error| DaemonError::LocalTransport {
        operation: "persist machine name",
        message: format!(
            "{}: {error}; check that this folder is writable",
            path.display()
        ),
    })?;
    Ok(name)
}

impl DaemonConfig {
    /// `None` goes back to the computer's own name for this kernel only.
    pub fn set_chosen_machine_name(&mut self, name: Option<&str>) -> Result<(), DaemonError> {
        let validated = save(&self.daemon_id, name)?;
        self.chosen_machine_name = validated;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::fs::OpenOptions;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    fn create_fifo(path: &Path) {
        let parent = path.parent().expect("fifo parent");
        fs::create_dir_all(parent).expect("create kernel-names dir");
        let c_path = CString::new(path.as_os_str().as_bytes()).expect("fifo path");
        // SAFETY: `c_path` is a valid NUL-terminated path for the duration of `mkfifo`.
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed: {}", io::Error::last_os_error());
    }

    fn unblock_fifo_reader(path: &Path) {
        let _ = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path);
    }

    #[test]
    fn row2901_fifo_machine_name_does_not_block_startup_and_falls_back_to_os_name() {
        crate::test_support::isolated_env_test!();
        let home = crate::test_temp_dir::TestTempDir::new("row2901-fifo");
        std::env::set_var("CHARIOX_HOME", home.path());
        std::env::remove_var("CHARIOX_DAEMON_ID");

        let fifo_path = home
            .path()
            .join("kernel-names")
            .join(file_key("kernel-fifo"));
        create_fifo(&fifo_path);

        let (tx, rx) = mpsc::sync_channel(1);
        let handle = std::thread::spawn(move || {
            let loaded = DaemonConfig::load_from_env_with_identity_loader(|_, _| {
                super::super::identity::RuntimeIdentity {
                    daemon_id: "kernel-fifo".to_string(),
                    machine_id: "machine-fifo".to_string(),
                    relay_public_key: "synthetic-public".to_string(),
                    relay_private_key: "synthetic-private".to_string(),
                }
            });
            let _ = tx.send(loaded);
        });

        let loaded = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(result) => {
                handle.join().expect("startup loader thread joined");
                result
            }
            Err(_) => {
                unblock_fifo_reader(&fifo_path);
                let _ = handle.join();
                panic!("DaemonConfig startup blocked on FIFO machine-name file");
            }
        };

        let mut config = loaded.expect("startup config falls back cleanly");
        config.machine_name_for_tests = Some("Host-OS".to_string());
        assert_eq!(config.chosen_machine_name, None);
        assert!(!config.machine_name_chosen());
        assert_eq!(config.machine_name().as_deref(), Some("Host-OS"));
    }

    #[test]
    fn row2901_oversized_and_invalid_machine_name_files_fall_back_to_os_name() {
        crate::test_support::isolated_env_test!();
        let home = crate::test_temp_dir::TestTempDir::new("row2901-invalid");
        std::env::set_var("CHARIOX_HOME", home.path());

        let names_dir = home.path().join("kernel-names");
        write_private_file(
            &names_dir.join(file_key("kernel-huge")),
            "a".repeat(2048).as_bytes(),
        )
        .expect("write huge file");
        write_private_file(
            &names_dir.join(file_key("kernel-long")),
            "x".repeat(65).as_bytes(),
        )
        .expect("write 65-char file");
        write_private_file(&names_dir.join(file_key("kernel-ctrl")), b"two\nlines")
            .expect("write control-char file");
        save("kernel-ok", Some("Studio Mac")).expect("save valid name");

        assert_eq!(load("kernel-huge"), None);
        assert_eq!(load("kernel-long"), None);
        assert_eq!(load("kernel-ctrl"), None);
        assert_eq!(load("kernel-ok").as_deref(), Some("Studio Mac"));
    }

    #[test]
    fn row2901_symlink_is_ignored_while_ordinary_mode_regular_file_still_loads() {
        crate::test_support::isolated_env_test!();
        let home = crate::test_temp_dir::TestTempDir::new("row2901-symlink-and-mode");
        std::env::set_var("CHARIOX_HOME", home.path());

        let names_dir = home.path().join("kernel-names");
        fs::create_dir_all(&names_dir).expect("create kernel-names dir");

        let target = home.path().join("elsewhere.txt");
        write_private_file(&target, b"Symlinked").expect("write target");
        symlink(&target, names_dir.join(file_key("kernel-link"))).expect("create symlink");

        let ordinary = names_dir.join(file_key("kernel-ordinary"));
        fs::write(&ordinary, b"Hand Made\n").expect("write ordinary-mode file");
        fs::set_permissions(&ordinary, fs::Permissions::from_mode(0o644))
            .expect("set ordinary mode");

        assert_eq!(load("kernel-link"), None);
        assert_eq!(load("kernel-ordinary").as_deref(), Some("Hand Made"));
    }
}
