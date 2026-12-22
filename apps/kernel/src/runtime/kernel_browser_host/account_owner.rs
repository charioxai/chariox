//! Row 1547 (#433): per-account Browser profile ownership, persisted atomically so signing out of
//! Cloud on a phone keeps the person's website sign-ins while a different account linking later
//! starts with a fresh isolated profile, crash-safely without moving Chromium directories.
use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};

const ACCOUNT_OWNER_FILE: &str = "account-owner.json";
const ACCOUNT_OWNER_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct BrowserAccountOwner {
    /// The first Cloud `user_id` that linked to this machine and claimed the pre-link `"local"`
    /// browser profile. Never overwritten once set (until a permanent remote wipe).
    pub(super) local_owner: Option<String>,
    /// The most recent Cloud `user_id` active on this machine. Stays set across local sign-out so
    /// the signed-out phone keeps that person's website sign-ins.
    pub(super) active_owner: Option<String>,
    /// True if the on-disk record was unreadable or invalid JSON: fail closed by never assigning
    /// the pre-link `"local"` profile to a Cloud user.
    pub(super) corrupt: bool,
}

#[derive(Serialize, Deserialize)]
struct StoredAccountOwner {
    version: u32,
    local_owner: Option<String>,
    active_owner: Option<String>,
}

pub(super) fn owner_file_path(root: &Path) -> PathBuf {
    root.join(ACCOUNT_OWNER_FILE)
}

pub(super) fn read_account_owner(root: &Path) -> BrowserAccountOwner {
    let path = owner_file_path(root);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return BrowserAccountOwner::default();
        }
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                %error,
                "Row 1547: browser account owner file unreadable; failing closed for Cloud accounts"
            );
            return BrowserAccountOwner {
                local_owner: None,
                active_owner: None,
                corrupt: true,
            };
        }
    };
    match serde_json::from_str::<StoredAccountOwner>(&raw) {
        Ok(stored) if stored.version == ACCOUNT_OWNER_VERSION => BrowserAccountOwner {
            local_owner: stored.local_owner.filter(|id| !id.trim().is_empty()),
            active_owner: stored.active_owner.filter(|id| !id.trim().is_empty()),
            corrupt: false,
        },
        Ok(stored) => {
            tracing::warn!(
                path = %path.display(),
                version = stored.version,
                "Row 1547: unknown browser account owner version; failing closed for Cloud accounts"
            );
            BrowserAccountOwner {
                local_owner: None,
                active_owner: None,
                corrupt: true,
            }
        }
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                %error,
                "Row 1547: corrupt browser account owner file; failing closed for Cloud accounts"
            );
            BrowserAccountOwner {
                local_owner: None,
                active_owner: None,
                corrupt: true,
            }
        }
    }
}

pub(super) fn write_account_owner(root: &Path, owner: &BrowserAccountOwner) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700));
    }
    let payload = serde_json::to_vec(&StoredAccountOwner {
        version: ACCOUNT_OWNER_VERSION,
        local_owner: owner.local_owner.clone(),
        active_owner: owner.active_owner.clone(),
    })
    .map_err(std::io::Error::other)?;
    let target = owner_file_path(root);
    let temp = root.join(format!(
        ".{ACCOUNT_OWNER_FILE}.{}.{}.tmp",
        std::process::id(),
        rand::random::<u64>()
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, &target)?;
        if let Ok(dir) = std::fs::File::open(root) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    write_result
}

/// Resolves the storage key for `user`. Collaborators always keep their own key. The machine owner
/// (`"local"`) uses `"local"` before any Cloud account links or while active as the first linked
/// account (`local_owner`), and uses `"cloud-account:<user_id>"` for any other linked account.
pub(super) fn profile_user_key(user: &str, owner: &BrowserAccountOwner) -> String {
    if user != crate::session::DEFAULT_LOCAL_USER_ID {
        return user.to_owned();
    }
    match owner.active_owner.as_deref() {
        None => crate::session::DEFAULT_LOCAL_USER_ID.to_owned(),
        Some(active) if !owner.corrupt && owner.local_owner.as_deref() == Some(active) => {
            crate::session::DEFAULT_LOCAL_USER_ID.to_owned()
        }
        Some(active) => format!("cloud-account:{active}"),
    }
}

pub(super) fn next_owner_for_cloud_user(
    current: &BrowserAccountOwner,
    user_id: &str,
) -> BrowserAccountOwner {
    let local_owner = if !current.corrupt && current.local_owner.is_none() {
        Some(user_id.to_owned())
    } else {
        current.local_owner.clone()
    };
    BrowserAccountOwner {
        local_owner,
        active_owner: Some(user_id.to_owned()),
        corrupt: current.corrupt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_temp_dir::TestTempDir;

    #[test]
    fn row_1547_account_owner_isolates_second_account_and_restores_first() {
        let root = TestTempDir::new("row1547-account-owner");
        let initial = read_account_owner(root.path());
        assert_eq!(profile_user_key("local", &initial), "local");

        // Account A links first and claims the pre-link local profile.
        let linked_a = next_owner_for_cloud_user(&initial, "user-a");
        write_account_owner(root.path(), &linked_a).unwrap();
        assert_eq!(profile_user_key("local", &linked_a), "local");

        // Reloading from disk preserves Account A across sign-out and restart.
        let reloaded = read_account_owner(root.path());
        assert_eq!(reloaded, linked_a);
        assert_eq!(profile_user_key("local", &reloaded), "local");

        // Account B links later: gets its own isolated key while local_owner stays Account A.
        let linked_b = next_owner_for_cloud_user(&reloaded, "user-b");
        write_account_owner(root.path(), &linked_b).unwrap();
        assert_eq!(profile_user_key("local", &linked_b), "cloud-account:user-b");
        assert_eq!(linked_b.local_owner.as_deref(), Some("user-a"));

        // Account A links back: gets the original "local" profile back.
        let back_a = next_owner_for_cloud_user(&linked_b, "user-a");
        write_account_owner(root.path(), &back_a).unwrap();
        assert_eq!(profile_user_key("local", &back_a), "local");

        // Collaborator keys are untouched.
        assert_eq!(profile_user_key("collab-1", &linked_b), "collab-1");
    }

    #[test]
    fn row_1547_corrupt_owner_file_fails_closed_for_cloud_accounts() {
        let root = TestTempDir::new("row1547-corrupt-owner");
        std::fs::write(owner_file_path(root.path()), b"{not valid json").unwrap();
        let corrupt = read_account_owner(root.path());
        assert!(corrupt.corrupt);
        let linked_b = next_owner_for_cloud_user(&corrupt, "user-b");
        assert_eq!(profile_user_key("local", &linked_b), "cloud-account:user-b");
    }
}
