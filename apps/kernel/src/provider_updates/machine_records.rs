//! What the kernels of one OS user on this machine share about provider installs: one private
//! file beside the provider locations. Up to nine kernels launch from one install, so its
//! release check, its skipped release, its running update and the kernels it serves are kept
//! once, for all of them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::DaemonError;
use crate::local::ComponentId;

pub(super) const RECORDS_DIR: &str = ".config/chariox";
pub(super) const RECORDS_FILE_NAME: &str = "provider-updates.json";
const RECORDS_FILE: &str = ".config/chariox/provider-updates.json";
const LOCK_FILE: &str = ".config/chariox/provider-updates.lock";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct InstallRecord {
    pub(super) component_id: ComponentId,
    pub(super) installed_version: Option<String>,
    /// The newest release of the install's channel at the last successful check.
    pub(super) latest_version: Option<String>,
    pub(super) skipped_version: Option<String>,
    pub(super) last_checked_at_ms: Option<u64>,
    pub(super) serving_kernel_ids: BTreeSet<String>,
    /// The update of this install that runs now: at most one per install on this machine.
    pub(super) applying: Option<Applying>,
    /// Why the last update did not install its release, until the installed version changes.
    pub(super) failure: Option<String>,
    /// Rises with every change of this record, so clients keep the newest across kernels.
    pub(super) revision: u64,
}

impl InstallRecord {
    pub(super) fn new(component_id: ComponentId) -> Self {
        Self {
            component_id,
            installed_version: None,
            latest_version: None,
            skipped_version: None,
            last_checked_at_ms: None,
            serving_kernel_ids: BTreeSet::new(),
            applying: None,
            failure: None,
            revision: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Applying {
    pub(super) version: String,
    pub(super) kernel_id: String,
    pub(super) started_at_ms: u64,
}

pub(super) type Records = BTreeMap<String, InstallRecord>;

#[derive(Default, Serialize, Deserialize)]
struct RecordsFile {
    #[serde(default)]
    installs: Records,
}

#[derive(Clone)]
pub(super) struct MachineRecords {
    /// The OS user's home, or a protected slice's private folder.
    home: PathBuf,
}

impl MachineRecords {
    pub(super) fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
        }
    }

    /// The records inside a protected slice. They stay out of the slice's home: saving and
    /// backing up refuse a home that holds this folder.
    pub(super) fn in_slice(private_root: &Path) -> Self {
        Self::new(&private_root.join("kernel"))
    }

    pub(super) fn dir(&self) -> PathBuf {
        self.home.join(RECORDS_DIR)
    }

    /// Moves the records an earlier kernel kept in `old` here, under both locks: a skipped
    /// release stays skipped and a running update stays known. Takes away only the records and
    /// their lock, and the folder once it is empty; whatever else is in it stays.
    pub(super) fn take_over(&self, old: &Self) -> Result<(), DaemonError> {
        let is_file = |file: &str| {
            std::fs::symlink_metadata(old.home.join(file)).is_ok_and(|entry| entry.is_file())
        };
        if is_file(RECORDS_FILE) || is_file(LOCK_FILE) {
            let _old_lock = old.lock()?;
            if is_file(RECORDS_FILE) {
                let left = old.read();
                self.update(|records| {
                    for (install_id, record) in left {
                        records.entry(install_id).or_insert(record);
                    }
                })?;
                remove_file(&old.home.join(RECORDS_FILE))?;
            }
            if is_file(LOCK_FILE) {
                remove_file(&old.home.join(LOCK_FILE))?;
            }
        }
        match std::fs::remove_dir(old.dir()) {
            Err(error)
                if !matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::NotADirectory
                        | std::io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                Err(records_error(error.to_string()))
            }
            _ => Ok(()),
        }
    }

    /// Changes the records under the machine-wide lock, so two kernels never lose each other's
    /// change. Each changed record gets the next revision. Returns the records and whether
    /// anything changed.
    pub(super) fn update(
        &self,
        change: impl FnOnce(&mut Records),
    ) -> Result<(Records, bool), DaemonError> {
        let _lock = self.lock()?;
        let before = self.read();
        let mut after = before.clone();
        change(&mut after);
        let mut changed = before.len() != after.len();
        for (install_id, record) in &mut after {
            let previous = before.get(install_id);
            if previous.is_some_and(|previous| previous == record) {
                continue;
            }
            changed = true;
            record.revision = previous.map_or(record.revision, |previous| previous.revision) + 1;
        }
        if changed {
            let bytes = serde_json::to_vec_pretty(&RecordsFile {
                installs: after.clone(),
            })
            .map_err(|error| records_error(error.to_string()))?;
            crate::account_profile::write_private_machine_file(
                &self.home.join(RECORDS_FILE),
                &bytes,
            )?;
        }
        Ok((after, changed))
    }

    /// The file is replaced whole, so a read without the lock sees one complete version.
    pub(super) fn read(&self) -> Records {
        let path = self.home.join(RECORDS_FILE);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Records::new(),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.provider_updates",
                    "machine provider update records are unreadable; starting over",
                    serde_json::json!({ "error": error.to_string() }),
                );
                return Records::new();
            }
        };
        // Every record is rebuilt by the next check; only a skipped release is lost.
        serde_json::from_slice::<RecordsFile>(&bytes)
            .map(|file| file.installs)
            .unwrap_or_else(|error| {
                crate::logging::warn_with_fields(
                    "daemon.provider_updates",
                    "machine provider update records are malformed; starting over",
                    serde_json::json!({ "error": error.to_string() }),
                );
                Records::new()
            })
    }

    fn lock(&self) -> Result<std::fs::File, DaemonError> {
        let path = self.home.join(LOCK_FILE);
        if let Some(parent) = path.parent() {
            let mut directory = std::fs::DirBuilder::new();
            directory.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
            directory
                .create(parent)
                .map_err(|error| records_error(error.to_string()))?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options
            .open(&path)
            .map_err(|error| records_error(error.to_string()))?;
        fs2::FileExt::lock_exclusive(&file).map_err(|error| records_error(error.to_string()))?;
        Ok(file)
    }
}

fn remove_file(path: &Path) -> Result<(), DaemonError> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(records_error(error.to_string()))
        }
        _ => Ok(()),
    }
}

fn records_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "update machine provider update records",
        message,
    }
}
