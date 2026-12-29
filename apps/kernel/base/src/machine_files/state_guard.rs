// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What Files on a machine never touches: the kernel's own state. Its home, config, state and logs
//! hold keys, tokens and history, and the Vault holds the secrets; no client and no agent lists,
//! reads or writes there through Files, however the path is spelled (links and `..` included).
use std::path::{Component, Path, PathBuf};

/// The folders and the Vault file (plus its companions) Files stays out of.
#[derive(Debug, Clone, Default)]
pub struct StateGuard {
    protected: Vec<PathBuf>,
    vault_file: Option<PathBuf>,
    /// Kernel-owned prompt attachment folder (`<state_dir>/chariox-terminal-prompt-attachments`).
    /// Exact files below `<session>/<agent>/` may be read/stat'd through Files so agents can
    /// open files attached to a message, while directory listing and writes stay refused.
    readable_prompt_attachments: Option<PathBuf>,
}

impl StateGuard {
    /// This kernel's state folders plus the Vault at `vault` (a path as configured, `~/` allowed).
    pub fn new(vault: Option<&str>) -> Self {
        let mut protected = crate::config::kernel_state_roots();
        let vault_file = vault.map(expand_home).map(|path| settle(&path));
        if let Some(vault_path) = &vault_file {
            protected.push(vault_path.clone());
        }
        protected.sort();
        protected.dedup();
        let readable_prompt_attachments = Some(settle(
            &crate::prompt_attachment_storage::inline_prompt_attachment_base_dir(),
        ));
        Self {
            protected: protected.iter().map(|path| settle(path)).collect(),
            vault_file,
            readable_prompt_attachments,
        }
    }

    fn is_vault_companion_path(&self, settled: &Path) -> bool {
        let Some(vault) = &self.vault_file else {
            return false;
        };
        if settled.parent() != vault.parent() {
            return false;
        }
        let (Some(vault_name), Some(name)) = (
            vault.file_name().and_then(|v| v.to_str()),
            settled.file_name().and_then(|v| v.to_str()),
        ) else {
            return false;
        };
        crate::secret::is_vault_companion(vault_name, name)
    }

    fn is_readable_prompt_attachment_file(&self, settled: &Path) -> bool {
        if self.vault_file.as_deref() == Some(settled) || self.is_vault_companion_path(settled) {
            return false;
        }
        let Some(base) = &self.readable_prompt_attachments else {
            return false;
        };
        let Ok(relative) = settled.strip_prefix(base) else {
            return false;
        };
        // Require `<session>/<agent>/<file>` (or `<session>/<agent>/card-file-.../<file>`),
        // never allowing the store root, a Room folder, an agent folder, or nested
        // `card-file-*` directories to be listed or stat'd as directories.
        if relative.components().count() < 3 {
            return false;
        }
        !std::fs::symlink_metadata(settled).is_ok_and(|meta| meta.is_dir())
    }

    /// Why `path` may not be read/stat'd, or `Ok` when it lies outside the kernel's state
    /// (or names an exact prompt-attachment file under `<state_dir>/chariox-terminal-prompt-attachments/<session>/<agent>/`).
    pub fn check(&self, path: &Path) -> Result<(), String> {
        let settled = settle(path);
        if self.is_readable_prompt_attachment_file(&settled) {
            return Ok(());
        }
        self.check_settled_protected(path, &settled)
    }

    /// Why `path` may not be written or deleted: every path inside the kernel's own state
    /// or Vault is refused, including kernel-managed prompt attachments.
    pub fn check_write(&self, path: &Path) -> Result<(), String> {
        let settled = settle(path);
        self.check_settled_protected(path, &settled)
    }

    fn check_settled_protected(&self, path: &Path, settled: &Path) -> Result<(), String> {
        if self.protected.iter().any(|root| settled.starts_with(root))
            || self.is_vault_companion_path(settled)
        {
            return Err(format!(
                "`{}` is part of this kernel's own state or Vault, which Files never lists, reads or writes",
                path.display()
            ));
        }
        Ok(())
    }

    /// Why `path` may not be replaced: besides what `check_write` refuses, a folder that holds the
    /// kernel's state or Vault would take them along when it is set aside and removed.
    pub fn check_replace(&self, path: &Path) -> Result<(), String> {
        self.check_write(path)?;
        let settled = settle(path);
        if self.protected.iter().any(|root| root.starts_with(&settled)) {
            return Err(format!(
                "`{}` holds this kernel's own state or Vault, which Files never replaces or deletes",
                path.display()
            ));
        }
        Ok(())
    }
}

fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

/// `path` with its links resolved as far as it exists and `.`/`..` folded in below that, so a
/// path that does not exist yet (a file about to be written) is placed where it would land.
fn settle(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut resolved = PathBuf::new();
    let mut components = absolute.components().peekable();
    while let Some(component) = components.next() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => {
                resolved.push(other);
                // A link anywhere on the way is followed at once, so `..` after it folds into
                // the real parent as the OS would.
                if let Ok(real) = resolved.canonicalize() {
                    resolved = real;
                } else {
                    // Below the last real folder nothing can be a link: fold the rest by name.
                    for rest in components.by_ref() {
                        match rest {
                            Component::ParentDir => {
                                resolved.pop();
                            }
                            Component::CurDir => {}
                            rest => resolved.push(rest),
                        }
                    }
                    break;
                }
            }
        }
    }
    resolved
}
