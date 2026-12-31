// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The name the owner gives a kernel. It belongs to that kernel alone, stored inside its own
//! `CHARIOX_HOME` keyed by `daemon_id`, so another kernel on the same computer keeps its own name
//! and a reset clears only the kernel that was reset.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

#[cfg(any(test, feature = "test-support"))]
use super::paths::chariox_home_dir;
use super::paths::default_config_dir;
use super::private_file::write_private_file;
use super::DaemonConfig;
use crate::error::DaemonError;

const MAX_MACHINE_NAME_CHARS: usize = 64;
const MAX_MACHINE_NAME_FILE_BYTES: u64 = 1024;
const READ_TIMEOUT: Duration = Duration::from_millis(500);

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
    let path = file_for(daemon_id)?;
    load_from_path_with_timeout(&path, READ_TIMEOUT, read_bounded_name_file)
}

fn load_from_path_with_timeout<F>(path: &Path, timeout: Duration, reader: F) -> Option<String>
where
    F: FnOnce(&Path) -> Result<Option<String>, String> + Send + 'static,
{
    let owned_path = path.to_path_buf();
    let (tx, rx) = mpsc::sync_channel(1);
    let spawn_result = std::thread::Builder::new()
        .name("chariox-machine-name".to_string())
        .spawn(move || {
            let _ = tx.send(reader(&owned_path));
        });
    if let Err(error) = spawn_result {
        tracing::warn!(
            path = %path.display(),
            error = %error,
            "could not start machine name reader; using the computer's own name"
        );
        return None;
    }
    match rx.recv_timeout(timeout) {
        Ok(Ok(name)) => name,
        Ok(Err(reason)) => {
            tracing::warn!(
                path = %path.display(),
                reason = %reason,
                "ignoring stored machine name; using the computer's own name"
            );
            None
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
            tracing::warn!(
                path = %path.display(),
                timeout_ms,
                "timed out reading stored machine name; using the computer's own name"
            );
            None
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            tracing::warn!(
                path = %path.display(),
                "machine name reader stopped unexpectedly; using the computer's own name"
            );
            None
        }
    }
}

fn read_bounded_name_file(path: &Path) -> Result<Option<String>, String> {
    #[cfg(not(unix))]
    {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err("file is a symbolic link".to_string());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("cannot inspect file: {error}")),
        }
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK stops a FIFO or special file with no writer from blocking startup;
        // O_NOFOLLOW refuses symlinks without a separate stat/open race.
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot open file: {error}")),
    };
    let metadata = file
        .metadata()
        .map_err(|error| format!("cannot inspect file: {error}"))?;
    if !metadata.is_file() {
        return Err("not a regular file".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // Keep reading a hand-made plain file with ordinary permissions so nobody loses a
        // chosen name, while warning that its ownership or permissions are not private.
        // SAFETY: geteuid has no preconditions and returns this process's effective UID.
        let current_uid = unsafe { libc::geteuid() };
        let mode = metadata.permissions().mode() & 0o777;
        if metadata.uid() != current_uid || mode & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                file_uid = metadata.uid(),
                current_uid,
                mode = format_args!("{mode:04o}"),
                "stored machine name file is not private (expected owner-only 0600); still reading it"
            );
        }
    }
    if metadata.len() > MAX_MACHINE_NAME_FILE_BYTES {
        return Err(format!("file exceeds {MAX_MACHINE_NAME_FILE_BYTES} bytes"));
    }
    let capacity = usize::try_from(metadata.len()).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    file.take(MAX_MACHINE_NAME_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read file: {error}"))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_MACHINE_NAME_FILE_BYTES {
        return Err(format!("file exceeds {MAX_MACHINE_NAME_FILE_BYTES} bytes"));
    }
    let raw = String::from_utf8(bytes).map_err(|_| "file is not valid UTF-8".to_string())?;
    let name = validate(&raw).map_err(|error| error.to_string())?;
    Ok(Some(name))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Instant;

    #[test]
    fn row2901_stalled_machine_name_read_times_out_and_falls_back() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let reader_gate = Arc::clone(&gate);
        let started = Instant::now();

        let result = load_from_path_with_timeout(
            Path::new("/nonexistent/stalled-machine-name"),
            Duration::from_millis(50),
            move |_| {
                let (lock, cvar) = &*reader_gate;
                let guard = lock.lock().expect("lock release gate");
                let _ = cvar
                    .wait_timeout_while(guard, Duration::from_secs(5), |released| !*released)
                    .expect("wait on release gate");
                Ok(Some("Never Reached".to_string()))
            },
        );

        let elapsed = started.elapsed();
        let (lock, cvar) = &*gate;
        *lock.lock().expect("lock release gate") = true;
        cvar.notify_all();

        assert_eq!(result, None);
        assert!(
            elapsed < Duration::from_millis(500),
            "stalled reader should time out promptly, took {elapsed:?}"
        );
    }

    #[test]
    fn row2901_missing_file_and_trailing_newline_behave_as_expected() {
        let dir = crate::test_temp_dir::TestTempDir::new("row2901-valid");
        let missing = dir.path().join("missing");
        assert_eq!(
            load_from_path_with_timeout(&missing, READ_TIMEOUT, read_bounded_name_file),
            None
        );

        let valid = dir.path().join("valid");
        write_private_file(&valid, b"Studio Mac\n").expect("write valid file");
        assert_eq!(
            load_from_path_with_timeout(&valid, READ_TIMEOUT, read_bounded_name_file).as_deref(),
            Some("Studio Mac")
        );
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};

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
                    super::super::super::identity::RuntimeIdentity {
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
}
