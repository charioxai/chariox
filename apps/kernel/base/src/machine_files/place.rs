// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A whole machine as the place a copy reads from and writes to: absolute paths, links followed as
//! the OS does, and everything below the kernel's own state refused.
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::StateGuard;
use crate::agent_file_copy::{Access, Place};

/// The prefix of the hidden file a copy stages its bytes in beside the destination.
const STAGING_PREFIX: &str = ".chariox-copy-";

#[derive(Debug, Clone)]
pub struct Machine {
    guard: Arc<StateGuard>,
}

impl Machine {
    pub fn new(guard: StateGuard) -> Self {
        Self {
            guard: Arc::new(guard),
        }
    }

    pub fn guard(&self) -> &StateGuard {
        &self.guard
    }

    /// The absolute path `path` names: `~/` is the kernel user's home, `.` and `..` are refused so a
    /// path means what it says.
    pub fn absolute(path: &str) -> Result<PathBuf, String> {
        let expanded = match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
            (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
            _ => PathBuf::from(path),
        };
        if !expanded.is_absolute() {
            return Err(format!(
                "`{path}` is not an absolute path; start it with / or ~/"
            ));
        }
        if expanded
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
        {
            return Err(format!("`{path}` must not contain `.` or `..`"));
        }
        Ok(expanded)
    }
}

impl Place for Machine {
    fn resolve(&self, path: &str, access: Access) -> Result<PathBuf, String> {
        let absolute = Self::absolute(path)?;
        let name = absolute
            .file_name()
            .ok_or_else(|| format!("`{path}` names no file"))?;
        if name.to_string_lossy().starts_with(STAGING_PREFIX) {
            return Err(format!(
                "`{path}` is one of Chariox's own transfer files; choose another name"
            ));
        }
        match access {
            Access::Read => {
                self.guard.check(&absolute)?;
                let real = absolute
                    .canonicalize()
                    .map_err(|_| format!("`{path}` does not exist"))?;
                self.guard.check(&real)?;
                if real.is_dir() {
                    return Err(format!("`{path}` is a folder; copy it as a folder"));
                }
                Ok(real)
            }
            Access::Write => {
                self.guard.check_write(&absolute)?;
                let target =
                    crate::runtime::kernel_files::prepare_write_target(&absolute, &self.guard)
                        .map_err(|error| match error {
                            crate::error::DaemonError::MachineRequest { message, .. } => message,
                            error => error.to_string(),
                        })?;
                if target.is_dir() {
                    return Err(format!("`{path}` is a folder"));
                }
                Ok(target)
            }
        }
    }

    fn accepts_files(&self) -> Result<(), String> {
        Ok(())
    }

    fn max_file_bytes(&self) -> u64 {
        u64::MAX
    }

    fn root(&self) -> &Path {
        Path::new("/")
    }
}
