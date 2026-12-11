//! The name the owner gives this computer, kept in the config every kernel of the computer
//! shares (`CHARIOX_HOME`), so a rename through one kernel is the name of all of them.

use super::persisted_daemon::{load_persisted_daemon_config, update_persisted_daemon_config};
use super::DaemonConfig;
use crate::error::DaemonError;

const MAX_MACHINE_NAME_CHARS: usize = 64;

pub(super) fn chosen() -> Option<String> {
    load_persisted_daemon_config().machine_name
}

/// The one check of a chosen name, at the boundary: what is stored is what it returns.
pub(crate) fn validate(raw: &str) -> Result<String, DaemonError> {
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
    pub(crate) fn set_chosen_machine_name(name: Option<&str>) -> Result<(), DaemonError> {
        let name = name.map(validate).transpose()?;
        update_persisted_daemon_config("persist machine name", |persisted| {
            persisted.machine_name = name;
            Ok(())
        })
    }
}
