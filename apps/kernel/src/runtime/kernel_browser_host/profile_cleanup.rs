//! Row 61: stop running browser hosts and purge their profile directories when a kernel is unlinked.
use super::*;
use std::path::Path;

#[cfg(unix)]
const LINUX_BROWSER_HOME_BASE: &str = "/var/lib/chariox-browser";

impl KernelBrowserHost {
    /// Stop all running browser controllers and remove this kernel's browser profile directories
    /// (both under `<state_dir>/kernel-browser` and, on root Linux, matching verified entries under
    /// `/var/lib/chariox-browser/<sha256(profile_root)>`). Leaves the host usable if re-linked later.
    pub(crate) fn purge_profiles(&self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let owner_uid = unsafe { libc::geteuid() };
            let linux_base = (owner_uid == 0).then(|| Path::new(LINUX_BROWSER_HOME_BASE));
            self.purge_profiles_with_linux_base(linux_base, owner_uid)
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.purge_profiles_with_linux_base(None, 0)
        }
    }

    pub(crate) fn purge_profiles_with_linux_base(
        &self,
        linux_base: Option<&Path>,
        owner_uid: u32,
    ) -> Result<(), String> {
        let mut gates = Vec::new();
        let (browsers, mut profile_roots) = {
            let mut state = self
                .inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?;
            for presence in std::mem::take(&mut state.presence).into_values() {
                presence.fence.request_cancel();
                gates.push(presence.gate);
            }
            let mut roots = BTreeSet::new();
            for user in state.browsers.keys().chain(state.actors.keys()) {
                roots.insert(self.profile_root(user));
            }
            state.loaded.clear();
            state.retire_lanes.clear();
            state.actors.clear();
            state.stopped_by_request.clear();
            state.download_sessions.clear();
            (std::mem::take(&mut state.browsers), roots)
        };
        for gate in gates {
            drop(gate.lock().unwrap_or_else(|e| e.into_inner()));
        }
        let mut first_error = None;
        for (_, browser) in browsers {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if let Err(error) = backend.stop() {
                first_error.get_or_insert(error);
            }
        }
        if let Ok(keys) = self.profile_keys() {
            for key in keys {
                profile_roots.insert(self.root.join(key));
            }
        }
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Err(error) = remove_tree_nofollow(&path) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        first_error.get_or_insert(format!(
                            "Row 61: failed to remove browser profile {}: {error}",
                            path.display()
                        ));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir(&self.root);
        #[cfg(unix)]
        if let Some(base) = linux_base {
            for profile_root in &profile_roots {
                if let Err(error) = reclaim_owned_browser_home(base, profile_root, owner_uid) {
                    first_error.get_or_insert(format!(
                        "Row 61: failed to reclaim browser home for {}: {error}",
                        profile_root.display()
                    ));
                }
            }
        }
        #[cfg(not(unix))]
        let _ = (linux_base, owner_uid, profile_roots);
        first_error.map_or(Ok(()), Err)
    }
}

#[cfg(unix)]
fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(unix)]
fn remove_tree_nofollow(path: &Path) -> std::io::Result<()> {
    use rustix::fs::{self, Mode, OFlags};
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Some(name) = path.file_name() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no file name",
        ));
    };
    let name = CString::new(name.as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains NUL byte")
    })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent_fd = fs::open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let parent_stat = fs::fstat(&parent_fd)?;
    remove_entry_same_dev(&parent_fd, &name, parent_stat.st_dev)
}

#[cfg(not(unix))]
fn remove_tree_nofollow(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(unix)]
fn remove_entry_same_dev(
    parent: &std::os::fd::OwnedFd,
    name: &std::ffi::CStr,
    allowed_dev: u64,
) -> std::io::Result<()> {
    use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};

    let entry = match fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(error) if error == rustix::io::Errno::NOENT => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if FileType::from_raw_mode(entry.st_mode) != FileType::Directory {
        fs::unlinkat(parent, name, AtFlags::empty())?;
        return Ok(());
    }
    if entry.st_dev != allowed_dev {
        return Err(std::io::Error::other(
            "refused to cross filesystem boundary during browser profile cleanup",
        ));
    }
    let directory = fs::openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let opened = fs::fstat(&directory)?;
    if entry.st_dev != opened.st_dev || entry.st_ino != opened.st_ino {
        return Err(std::io::Error::other(
            "browser profile directory changed during cleanup",
        ));
    }
    let _ = fs::fchmod(&directory, Mode::from_raw_mode(opened.st_mode) | Mode::WUSR);
    for child in Dir::read_from(&directory)? {
        let child = child?;
        let child_name = child.file_name();
        if child_name.to_bytes() != b"." && child_name.to_bytes() != b".." {
            remove_entry_same_dev(&directory, child_name, allowed_dev)?;
        }
    }
    let current = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if current.st_dev != opened.st_dev || current.st_ino != opened.st_ino {
        return Err(std::io::Error::other(
            "browser profile directory changed before removal",
        ));
    }
    fs::unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

#[cfg(unix)]
fn profile_lock_in_use(entry_fd: &std::os::fd::OwnedFd) -> bool {
    use rustix::fs::{self, Mode, OFlags};

    let Ok(profile_fd) = fs::openat(
        entry_fd,
        "profile",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return false;
    };
    let Ok(link) = fs::readlinkat(&profile_fd, "SingletonLock", Vec::new()) else {
        return false;
    };
    let text = link.to_string_lossy();
    let Some((_, pid_text)) = text.rsplit_once('-') else {
        return false;
    };
    let Ok(pid) = pid_text.parse::<i32>() else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    // Check whether the lock holder PID is alive without sending a terminating signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(unix)]
fn verified_owner_record_matches(
    entry_fd: &std::os::fd::OwnedFd,
    expected_root: &str,
    expected_digest: &str,
    owner_uid: u32,
) -> bool {
    use rustix::fs::{self, FileType, Mode, OFlags};
    use std::io::Read;

    let Ok(record_fd) = fs::openat(
        entry_fd,
        "owner.json",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return false;
    };
    let Ok(info) = fs::fstat(&record_fd) else {
        return false;
    };
    if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile
        || info.st_uid != owner_uid
        || (info.st_mode & 0o022) != 0
        || info.st_size <= 0
        || info.st_size > 4096
    {
        return false;
    }
    let mut file = std::fs::File::from(record_fd);
    let mut raw = String::new();
    if file.read_to_string(&mut raw).is_err() {
        return false;
    }
    let Ok(record) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    record.get("version").and_then(Value::as_u64) == Some(1)
        && record
            .get("root")
            .and_then(Value::as_str)
            .is_some_and(|root| {
                Path::new(root).is_absolute()
                    && root == expected_root
                    && sha256_hex(root.as_bytes()) == expected_digest
            })
}

/// Safely reclaim `<base>/<sha256(profile_root)>` only when `owner.json` verifies ownership and
/// the browser profile is not held by a live Chromium process. Mirrors `linux-browser-user.mjs`.
#[cfg(unix)]
pub(super) fn reclaim_owned_browser_home(
    base: &Path,
    profile_root: &Path,
    owner_uid: u32,
) -> std::io::Result<bool> {
    use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Some(expected_root) = profile_root.to_str() else {
        return Ok(false);
    };
    let digest = sha256_hex(profile_root.as_os_str().as_bytes());
    let base_fd = match fs::open(
        base,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(error) if error == rustix::io::Errno::NOENT => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let base_stat = fs::fstat(&base_fd)?;
    if base_stat.st_uid != owner_uid {
        return Ok(false);
    }
    let entry_name = CString::new(digest.as_bytes()).expect("hex digest has no NUL");
    let entry_stat = match fs::statat(&base_fd, &entry_name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(error) if error == rustix::io::Errno::NOENT => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if FileType::from_raw_mode(entry_stat.st_mode) != FileType::Directory
        || entry_stat.st_uid != owner_uid
        || entry_stat.st_dev != base_stat.st_dev
    {
        return Ok(false);
    }
    let entry_fd = fs::openat(
        &base_fd,
        &entry_name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let opened = fs::fstat(&entry_fd)?;
    if opened.st_dev != entry_stat.st_dev
        || opened.st_ino != entry_stat.st_ino
        || !verified_owner_record_matches(&entry_fd, expected_root, &digest, owner_uid)
        || profile_lock_in_use(&entry_fd)
    {
        return Ok(false);
    }
    drop(entry_fd);
    let doomed_name = CString::new(format!(".reclaim-{digest}")).expect("hex digest has no NUL");
    match fs::renameat(&base_fd, &entry_name, &base_fd, &doomed_name) {
        Ok(()) => {}
        Err(error) if error == rustix::io::Errno::NOENT => return Ok(false),
        Err(error) => return Err(error.into()),
    }
    remove_entry_same_dev(&base_fd, &doomed_name, base_stat.st_dev)?;
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_temp_dir::TestTempDir;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const CONTROLLER: &str = r#"set -eu
root=$1
printf 'boot\n' >> "$root/boots"
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"#;

    fn write_owner_record(dir: &Path, root: &Path) {
        let record = dir.join("owner.json");
        std::fs::write(
            &record,
            serde_json::json!({"version": 1, "root": root.to_str().unwrap()}).to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn purge_profiles_stops_browser_removes_local_and_linux_homes_and_allows_relink() {
        let dir = TestTempDir::new("row61-purge-happy");
        let state_root = dir.join("state");
        let linux_base = dir.join("linux-browser-base");
        std::fs::create_dir_all(&state_root).unwrap();
        std::fs::create_dir_all(&linux_base).unwrap();
        let script = dir.join("controller.sh");
        std::fs::write(&script, CONTROLLER).unwrap();

        let host = KernelBrowserHost::new(state_root.clone());
        host.install_fixture_backend("alice", &script, dir.path());
        host.protected_request(
            "alice",
            None,
            "host.browser",
            serde_json::json!({"op": "start"}),
            serde_json::json!({"values":[],"targets":[],"unknown":false}),
        )
        .unwrap();

        let profile_root = host.profile_root("alice");
        std::fs::create_dir_all(&profile_root).unwrap();
        std::fs::write(profile_root.join("tabs.json"), b"[]").unwrap();

        let digest = sha256_hex(profile_root.as_os_str().as_bytes());
        let linux_home = linux_base.join(&digest);
        std::fs::create_dir_all(linux_home.join("profile")).unwrap();
        std::fs::write(linux_home.join("profile/Cookies"), b"session").unwrap();
        write_owner_record(&linux_home, &profile_root);

        let uid = unsafe { libc::geteuid() };
        host.purge_profiles_with_linux_base(Some(&linux_base), uid)
            .unwrap();

        assert!(!profile_root.exists(), "local profile dir must be removed");
        assert!(
            !linux_home.exists(),
            "verified linux browser home must be removed"
        );
        assert!(
            std::fs::read_dir(&linux_base).unwrap().next().is_none(),
            "no leftover .reclaim-* entries"
        );

        // Host remains usable if the kernel is re-linked later.
        host.install_fixture_backend("alice", &script, dir.path());
        host.protected_request(
            "alice",
            None,
            "host.browser",
            serde_json::json!({"op": "start"}),
            serde_json::json!({"values":[],"targets":[],"unknown":false}),
        )
        .unwrap();
        host.shutdown().unwrap();
    }

    #[test]
    fn reclaim_refuses_missing_forged_symlinked_or_live_lock_browser_homes() {
        let dir = TestTempDir::new("row61-reclaim-guards");
        let base = dir.join("base");
        std::fs::create_dir_all(&base).unwrap();
        let uid = unsafe { libc::geteuid() };

        // 1. Missing owner.json (legacy dir).
        let legacy_root = dir.join("legacy");
        let legacy_dir = base.join(sha256_hex(legacy_root.as_os_str().as_bytes()));
        std::fs::create_dir_all(&legacy_dir).unwrap();
        assert!(!reclaim_owned_browser_home(&base, &legacy_root, uid).unwrap());
        assert!(legacy_dir.exists());

        // 2. Forged owner.json naming a different root.
        let forged_root = dir.join("forged");
        let forged_dir = base.join(sha256_hex(forged_root.as_os_str().as_bytes()));
        std::fs::create_dir_all(&forged_dir).unwrap();
        write_owner_record(&forged_dir, &dir.join("other"));
        assert!(!reclaim_owned_browser_home(&base, &forged_root, uid).unwrap());
        assert!(forged_dir.exists());

        // 3. Symlinked owner.json.
        let sym_record_root = dir.join("sym-record");
        let sym_record_dir = base.join(sha256_hex(sym_record_root.as_os_str().as_bytes()));
        std::fs::create_dir_all(&sym_record_dir).unwrap();
        let outside_record = dir.join("outside-owner.json");
        std::fs::write(
            &outside_record,
            serde_json::json!({"version": 1, "root": sym_record_root.to_str().unwrap()})
                .to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&outside_record, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&outside_record, sym_record_dir.join("owner.json")).unwrap();
        assert!(!reclaim_owned_browser_home(&base, &sym_record_root, uid).unwrap());
        assert!(sym_record_dir.exists());

        // 4. Entry itself is a symlink to another directory.
        let sym_entry_root = dir.join("sym-entry");
        let target = dir.join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        write_owner_record(&target, &sym_entry_root);
        let sym_entry = base.join(sha256_hex(sym_entry_root.as_os_str().as_bytes()));
        symlink(&target, &sym_entry).unwrap();
        assert!(!reclaim_owned_browser_home(&base, &sym_entry_root, uid).unwrap());
        assert!(target.join("owner.json").exists());

        // 5. Live SingletonLock pointing to this process's PID.
        let live_root = dir.join("live");
        let live_dir = base.join(sha256_hex(live_root.as_os_str().as_bytes()));
        std::fs::create_dir_all(live_dir.join("profile")).unwrap();
        write_owner_record(&live_dir, &live_root);
        symlink(
            format!("fixture-host-{}", std::process::id()),
            live_dir.join("profile/SingletonLock"),
        )
        .unwrap();
        assert!(!reclaim_owned_browser_home(&base, &live_root, uid).unwrap());
        assert!(live_dir.exists());
    }

    #[test]
    fn reclaim_never_follows_inner_symlinks() {
        let dir = TestTempDir::new("row61-reclaim-symlinks");
        let base = dir.join("base");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(outside.join("tree")).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        std::fs::write(outside.join("tree/keep.txt"), b"keep").unwrap();

        let profile_root = dir.join("kernel-profile");
        let home_dir = base.join(sha256_hex(profile_root.as_os_str().as_bytes()));
        std::fs::create_dir_all(home_dir.join("profile")).unwrap();
        write_owner_record(&home_dir, &profile_root);
        symlink(outside.join("keep.txt"), home_dir.join("profile/link")).unwrap();
        symlink(outside.join("tree"), home_dir.join("profile/dirlink")).unwrap();

        let uid = unsafe { libc::geteuid() };
        assert!(reclaim_owned_browser_home(&base, &profile_root, uid).unwrap());
        assert!(!home_dir.exists());
        assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
        assert_eq!(
            std::fs::read(outside.join("tree/keep.txt")).unwrap(),
            b"keep"
        );
    }
}
