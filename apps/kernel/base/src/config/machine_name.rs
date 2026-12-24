//! The name the owner gives this computer. It names the computer, not a kernel, so it lives in one
//! file per OS user outside every `CHARIOX_HOME`: the kernels of the computer, in any home, read
//! the same name live, and a reset by one clears it for all.

use std::fs;
use std::io;
use std::path::PathBuf;

#[cfg(not(any(test, feature = "test-support")))]
use super::paths::machine_wide_config_dir;
use super::private_file::write_private_file;
use super::DaemonConfig;
use crate::error::DaemonError;

const MAX_MACHINE_NAME_CHARS: usize = 64;

/// Tests name their own file, so none of them reads or writes the real user's.
#[cfg(any(test, feature = "test-support"))]
pub const TEST_FILE_ENV: &str = "CHARIOX_TEST_MACHINE_NAME_FILE";

fn file() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    return std::env::var_os(TEST_FILE_ENV)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    #[cfg(not(any(test, feature = "test-support")))]
    Some(machine_wide_config_dir().join("machine-name"))
}

pub fn chosen() -> Option<String> {
    let name = fs::read_to_string(file()?).ok()?;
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

impl DaemonConfig {
    /// `None` goes back to the computer's own name.
    pub fn set_chosen_machine_name(name: Option<&str>) -> Result<(), DaemonError> {
        let name = name.map(validate).transpose()?;
        let path =
            file().expect("a test that renames the computer sets CHARIOX_TEST_MACHINE_NAME_FILE");
        let saved = match name {
            Some(name) => write_private_file(&path, name.as_bytes()),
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
        })
    }
}
