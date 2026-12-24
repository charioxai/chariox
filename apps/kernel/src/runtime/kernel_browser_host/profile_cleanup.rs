//! Row 61: stop running browser hosts and purge their profile directories when a kernel is unlinked.
use super::*;
use std::path::Path;

#[cfg(target_os = "linux")]
const LINUX_BROWSER_HOME_BASE: &str = "/var/lib/chariox-browser";

/// The browsers taken out of the host, the gates of starts under way and the profile folders.
type TakenBrowsers = (
    BTreeMap<String, Arc<Mutex<BrowserControllerProcessStdioBackend>>>,
    Vec<Arc<Mutex<()>>>,
    BTreeSet<PathBuf>,
);

impl KernelBrowserHost {
    /// Stop all running browser controllers cleanly without removing any profile files on disk
    /// (Row 1547: signing out of Cloud on a device keeps the person's Browser website sign-ins).
    pub(crate) fn retire_browsers_for_sign_out(&self) -> Result<(), String> {
        let (browsers, gates, _roots) = self.take_active_controllers_under_fence(false)?;
        let _fence = PurgeFence(&self.inner);
        for gate in gates {
            drop(gate.lock().unwrap_or_else(|e| e.into_inner()));
        }
        let mut errors = Vec::new();
        for (_, browser) in browsers {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if let Err(error) = backend.retire() {
                errors.push(error);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Row 1547: align the owner Browser profile namespace with the linked Cloud account.
    /// The first linked account claims `"local"` (keeping pre-link sign-ins). Any other account
    /// gets its own isolated profile directory; switching accounts retires running browsers first
    /// under the admission fence so no live Chromium crosses accounts. Signing out (`None`) keeps
    /// the last active owner in place.
    pub(crate) fn sync_cloud_owner(&self, user_id: Option<&str>) -> Result<(), String> {
        let Some(user_id) = user_id.map(str::trim).filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let (current, next, old_key, profile_changed) = {
            let state = self
                .inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?;
            let current = state.account_owner.clone();
            let next = account_owner::next_owner_for_cloud_user(&current, user_id);
            let old_key =
                account_owner::profile_user_key(crate::session::DEFAULT_LOCAL_USER_ID, &current);
            let new_key =
                account_owner::profile_user_key(crate::session::DEFAULT_LOCAL_USER_ID, &next);
            let changed = old_key != new_key;
            (current, next, old_key, changed)
        };
        if !profile_changed && current == next {
            return Ok(());
        }
        let (browsers, gates, _roots) = if profile_changed {
            self.take_active_controllers_under_fence(false)?
        } else {
            (BTreeMap::new(), Vec::new(), BTreeSet::new())
        };
        let _fence = profile_changed.then(|| PurgeFence(&self.inner));
        for gate in gates {
            drop(gate.lock().unwrap_or_else(|e| e.into_inner()));
        }
        let mut errors = Vec::new();
        for (_, browser) in browsers {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if let Err(error) = backend.retire() {
                errors.push(error);
            }
        }
        let mut effective_next = next.clone();
        if !next.corrupt {
            if let Err(error) = account_owner::write_account_owner(&self.root, &next) {
                errors.push(format!(
                    "Row 1547: failed to persist browser account owner: {error}"
                ));
                if current.local_owner.is_none() && next.local_owner.is_some() {
                    // Fail closed if the initial "local" claim could not be recorded durably so
                    // this account uses its own isolated namespace instead of unclaimed "local".
                    effective_next.local_owner = None;
                    effective_next.corrupt = true;
                }
            }
        }
        let effective_key =
            account_owner::profile_user_key(crate::session::DEFAULT_LOCAL_USER_ID, &effective_next);
        let fallback_changed = !profile_changed && old_key != effective_key;
        let _fallback_fence = if fallback_changed {
            let (fallback_browsers, fallback_gates, _roots) =
                self.take_active_controllers_under_fence(false)?;
            let fence = PurgeFence(&self.inner);
            for gate in fallback_gates {
                drop(gate.lock().unwrap_or_else(|e| e.into_inner()));
            }
            for (_, browser) in fallback_browsers {
                let mut backend = browser
                    .lock()
                    .map_err(|_| "MD-2: browser operation lock poisoned")?;
                if let Err(error) = backend.retire() {
                    errors.push(error);
                }
            }
            Some(fence)
        } else {
            None
        };
        {
            let mut state = self
                .inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?;
            state.account_owner = effective_next;
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn take_active_controllers_under_fence(
        &self,
        reset_account_owner: bool,
    ) -> Result<TakenBrowsers, String> {
        let mut gates = Vec::new();
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "MD-2: browser host lock poisoned")?;
        for presence in std::mem::take(&mut state.presence).into_values() {
            presence.fence.request_cancel();
            gates.push(presence.gate);
        }
        state.purges += 1;
        let mut roots = BTreeSet::new();
        for user in state.browsers.keys().chain(state.actors.keys()) {
            roots.insert(self.profile_root_with_owner(user, &state.account_owner));
        }
        state.loaded.clear();
        state.retire_lanes.clear();
        state.shutdown_handles.clear();
        state.actors.clear();
        state.stopped_by_request.clear();
        state.download_sessions.clear();
        if reset_account_owner {
            state.account_owner = account_owner::BrowserAccountOwner::default();
        }
        Ok((std::mem::take(&mut state.browsers), gates, roots))
    }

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
        let (browsers, gates, mut profile_roots) =
            self.take_active_controllers_under_fence(true)?;
        // Admission stays closed until every old controller is retired and its files are gone:
        // a controller admitted in between would reopen the profile being removed.
        let _fence = PurgeFence(&self.inner);
        for gate in gates {
            drop(gate.lock().unwrap_or_else(|e| e.into_inner()));
        }
        // A side directory can fail before the profile itself in directory order.
        // Report every path the owner still needs to remove.
        let mut errors = Vec::new();
        // Each controller lock drains the operation holding it; one that took the controller
        // earlier and locks it later finds it retired and cannot restart it on this profile.
        for (_, browser) in browsers {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if let Err(error) = backend.retire() {
                errors.push(error);
            }
        }
        #[cfg(test)]
        {
            let paused = self.inner.lock().unwrap().purge_paused.take();
            if let Some(paused) = paused {
                paused();
            }
        }
        if let Ok(keys) = self.profile_keys() {
            for key in keys {
                profile_roots.insert(self.root.join(key));
            }
        }
        match std::fs::read_dir(&self.root) {
            Ok(entries) => {
                for entry in entries {
                    let removed = entry.and_then(|entry| {
                        let path = entry.path();
                        remove_tree_nofollow(&path).map_err(|error| {
                            std::io::Error::new(
                                error.kind(),
                                format!("{}: {error}", path.display()),
                            )
                        })
                    });
                    if let Err(error) = removed {
                        if error.kind() != std::io::ErrorKind::NotFound {
                            errors
                                .push(format!("Row 61: failed to remove browser profile {error}"));
                        }
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                errors.push(format!(
                    "Row 61: failed to read browser profiles in {}: {error}",
                    self.root.display()
                ));
            }
        }
        let _ = std::fs::remove_dir(&self.root);
        #[cfg(unix)]
        if let Some(base) = linux_base {
            for profile_root in &profile_roots {
                if let Err(error) = reclaim_owned_browser_home(base, profile_root, owner_uid) {
                    errors.push(format!(
                        "Row 61: failed to reclaim browser home for {}: {error}",
                        profile_root.display()
                    ));
                }
            }
        }
        #[cfg(not(unix))]
        let _ = (linux_base, owner_uid, profile_roots);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

/// Reopens browser admission when a purge ends, whichever way it ends.
struct PurgeFence<'a>(&'a Mutex<HostState>);

impl Drop for PurgeFence<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).purges -= 1;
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
    allowed_dev: rustix::fs::Dev,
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
    fn purge_fences_browser_starts_until_the_old_profile_is_gone() {
        crate::test_support::isolated_env_test!();
        let dir = TestTempDir::new("row61-purge-fence");
        let state_root = dir.join("state");
        std::fs::create_dir_all(&state_root).unwrap();
        let controller = dir.join("controller.sh");
        std::fs::write(&controller, CONTROLLER).unwrap();
        // The host starts `<node> <script> stdio <profile root> <app storage>`: this controller
        // writes into the profile it is given, as Chrome would.
        let script = dir.join("host.sh");
        std::fs::write(
            &script,
            format!(
                "mkdir -p \"$2\"\nexec /bin/sh '{}' \"$2\"\n",
                controller.display()
            ),
        )
        .unwrap();
        std::env::set_var("CHARIOX_KERNEL_BROWSER_SCRIPT", &script);
        std::env::set_var("CHARIOX_BROWSER_CONTROLLER_NODE", "/bin/sh");
        let host = KernelBrowserHost::new(state_root);
        let start = |host: &KernelBrowserHost| {
            host.protected_request(
                "alice",
                None,
                "host.browser",
                serde_json::json!({"op": "start"}),
                serde_json::json!({"values":[],"targets":[],"unknown":false}),
            )
        };
        start(&host).unwrap();
        let profile_root = host.profile_root("alice");
        assert!(profile_root.join("boots").exists());
        // An operation that took the controller before the purge and locks it only afterwards.
        let earlier = host.backend("alice").unwrap();

        let (paused_tx, paused_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        host.inner.lock().unwrap().purge_paused = Some(Arc::new(move || {
            paused_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }));
        let purging = {
            let host = host.clone();
            std::thread::spawn(move || host.purge_profiles_with_linux_base(None, 0))
        };
        paused_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("purge pauses between stopping controllers and deleting profiles");
        let raced = start(&host);
        release_tx.send(()).unwrap();
        let purged = purging.join().unwrap();
        let replacement_left = host.inner.lock().unwrap().browsers.contains_key("alice");
        let restarted_earlier = earlier.lock().unwrap().start().is_ok();
        let profile_left = profile_root.exists();
        drop(earlier);
        let reopened = start(&host);
        let fresh_profile = profile_root.join("boots").exists();
        host.shutdown().unwrap();

        purged.unwrap();
        let refusal = raced.expect_err("a start during the purge must be refused");
        assert!(refusal.contains("being removed"), "{refusal}");
        assert!(
            !replacement_left,
            "no controller may be admitted on the purged profile"
        );
        assert!(
            !restarted_earlier,
            "a controller taken before the purge must not restart on the purged profile"
        );
        assert!(!profile_left, "the purged profile must be gone");
        reopened.expect("admission reopens once the purge has finished");
        assert!(fresh_profile, "a new start opens a fresh profile");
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

    #[test]
    fn row_1547_owner_sync_write_failure_never_serves_previous_account_profile() {
        let dir = TestTempDir::new("row1547-sync-write-failure");
        let state_root = dir.join("state");
        std::fs::create_dir_all(&state_root).unwrap();

        // Account A links first and owns the pre-link "local" profile.
        let host = KernelBrowserHost::new(state_root.clone());
        host.sync_cloud_owner(Some("user-a")).unwrap();
        let profile_a = host.profile_root("local");

        // Block persisting account-owner.json by replacing it with a directory so atomic rename
        // fails (EISDIR) even when tests run as root.
        let owner_file = account_owner::owner_file_path(&host.root);
        std::fs::remove_file(&owner_file).unwrap();
        std::fs::create_dir(&owner_file).unwrap();

        // Switching to Account B returns an error because persistence failed, yet MUST NOT leave
        // the in-memory host bound to Account A's retained "local" profile.
        let err = host.sync_cloud_owner(Some("user-b")).unwrap_err();
        assert!(
            err.contains("failed to persist browser account owner"),
            "{err}"
        );
        let profile_b = host.profile_root("local");
        assert_ne!(
            profile_b, profile_a,
            "Account B must get its isolated profile even when owner-record persistence fails"
        );

        // Likewise, if the initial owner claim on a fresh machine with a live Browser fails to
        // persist, fail closed AND retire the live pre-link controller so subsequent Browser ops
        // actually run on the isolated account profile instead of the cached "local" controller.
        crate::test_support::isolated_env_test!();
        let fresh_dir = TestTempDir::new("row1547-initial-claim-write-failure");
        let fresh_root = fresh_dir.join("state");
        std::fs::create_dir_all(&fresh_root).unwrap();
        let controller = fresh_dir.join("controller.sh");
        std::fs::write(&controller, CONTROLLER).unwrap();
        let script = fresh_dir.join("host.sh");
        std::fs::write(
            &script,
            format!(
                "mkdir -p \"$2\"\nexec /bin/sh '{}' \"$2\"\n",
                controller.display()
            ),
        )
        .unwrap();
        std::env::set_var("CHARIOX_KERNEL_BROWSER_SCRIPT", &script);
        std::env::set_var("CHARIOX_BROWSER_CONTROLLER_NODE", "/bin/sh");
        let fresh_host = KernelBrowserHost::new(fresh_root.clone());
        let start_local = |host: &KernelBrowserHost| {
            host.protected_request(
                "local",
                None,
                "host.browser",
                serde_json::json!({"op": "start"}),
                serde_json::json!({"values":[],"targets":[],"unknown":false}),
            )
        };
        start_local(&fresh_host).unwrap();
        let pre_link_local = fresh_host.profile_root("local");
        assert!(
            pre_link_local.join("boots").exists(),
            "pre-link controller must boot on local profile"
        );
        std::fs::create_dir_all(account_owner::owner_file_path(&fresh_host.root)).unwrap();
        let err = fresh_host.sync_cloud_owner(Some("user-a")).unwrap_err();
        assert!(
            err.contains("failed to persist browser account owner"),
            "{err}"
        );
        let isolated_profile = fresh_host.profile_root("local");
        assert_ne!(
            isolated_profile, pre_link_local,
            "initial Cloud link must fail closed when owner record cannot be persisted"
        );
        assert!(
            !fresh_host
                .inner
                .lock()
                .unwrap()
                .browsers
                .contains_key("local"),
            "failed initial claim must retire the live pre-link controller"
        );
        start_local(&fresh_host).unwrap();
        assert!(
            isolated_profile.join("boots").exists(),
            "post-failure Browser operation must boot on the isolated profile, not the cached pre-link controller"
        );
        fresh_host.shutdown().unwrap();
    }
}
