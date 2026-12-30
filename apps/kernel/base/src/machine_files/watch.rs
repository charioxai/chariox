//! Native invalidations only: no timers scan files or read their contents.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;

use super::{Machine, StateGuard};

pub const MAX_FILE_WATCH_PATHS: usize = 64;
const COALESCE: Duration = Duration::from_millis(20);

/// Result of one coalesced native filesystem invalidation window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileWatchBatch {
    /// Only these client-requested paths (verbatim as passed to `FileWatch::new`) changed.
    Paths(Vec<String>),
    /// Full resync required (overflow/error, link repointed, watched dir moved/removed/recreated).
    Resync,
}

struct RequestedEntry {
    /// Exact path string passed by the client (preserving `~`, symlinks, trailing slashes).
    raw: String,
    /// Absolute path after `Machine::absolute(&raw)`.
    abs: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedEntry {
    raw: String,
    abs: PathBuf,
    target: Option<PathBuf>,
    is_dir: bool,
    /// True when any component on the way to `abs` is a symlink or its real path differs.
    via_link: bool,
    /// True when this watched directory contained at least one direct symlink entry at `scanned_epoch`.
    contains_symlink: bool,
    /// True when an aliased mount point (device major:minor mounted at >1 path) sits directly in
    /// this watched directory. Tracked separately from `contains_symlink` so folder scans never clear it.
    contains_aliased_mount: bool,
    /// Epoch of `dirty_epoch` at which `contains_symlink` was last scanned off-lock in `rearm`.
    scanned_epoch: u64,
    /// Incremented by `classify_event` whenever entries inside this watched directory change.
    dirty_epoch: u64,
}

impl ResolvedEntry {
    fn symlink_dirty(&self) -> bool {
        self.dirty_epoch > self.scanned_epoch
    }
}

#[derive(Default)]
struct WatchIndex {
    entries: Vec<ResolvedEntry>,
    /// Any interest path (requested abs or canonical target) -> indices in `entries`.
    by_interest: BTreeMap<PathBuf, Vec<usize>>,
    /// Watched directory paths (abs and canonical target) -> indices in `entries`.
    dir_by_path: BTreeMap<PathBuf, Vec<usize>>,
    /// Interest paths that resolve to directories.
    dir_interests: BTreeSet<PathBuf>,
    /// Traversed symlinks on the way to any requested path: any event here forces Resync.
    links: BTreeSet<PathBuf>,
    /// True when two distinct non-symlink watched directories share `(dev, ino)` (e.g. bind mount).
    has_aliased_watched_dir: bool,
}

#[derive(Default)]
struct PendingChanges {
    resync: bool,
    /// Bounded by `MAX_FILE_WATCH_PATHS` because only client-requested strings enter this set.
    paths: BTreeSet<String>,
}

#[derive(Debug)]
enum EventEffect {
    Ignore,
    Resync,
    Paths(Vec<String>),
}

pub struct FileWatch {
    watcher: RecommendedWatcher,
    /// The paths the client asked for. A link in one of them is followed afresh at every
    /// invalidation, because kernel reads and listings follow it afresh too.
    requested: Vec<RequestedEntry>,
    /// What an event is checked against: requested paths, canonical targets, and traversed links.
    index: Arc<Mutex<WatchIndex>>,
    /// Accumulated changes since the last drain; mutated together with the 1-slot wakeup channel
    /// under this mutex so bursts, full channels, and mid-coalesce cancellation lose no path.
    pending_changes: Arc<Mutex<PendingChanges>>,
    watched: BTreeMap<PathBuf, (u64, u64)>,
    last_targets: Vec<(String, Option<PathBuf>)>,
    last_links: BTreeSet<PathBuf>,
    mount_watch: Arc<MountWatch>,
    aliased_mount_parents: BTreeSet<PathBuf>,
    armed: bool,
    guard: StateGuard,
    changed: mpsc::Receiver<()>,
    pending: bool,
}

impl FileWatch {
    pub fn new(paths: &[String], guard: StateGuard) -> Result<Self, String> {
        if paths.is_empty() || paths.len() > MAX_FILE_WATCH_PATHS {
            return Err(format!(
                "watch between 1 and {MAX_FILE_WATCH_PATHS} paths per client"
            ));
        }
        let mut seen_raw = BTreeSet::new();
        let mut requested = Vec::with_capacity(paths.len());
        for raw in paths {
            let abs = Machine::absolute(raw)?;
            guard.check(&abs)?;
            // Registration refuses a path that does not exist, just as the file read does.
            abs.canonicalize()
                .map_err(|e| format!("cannot watch {}: {e}", abs.display()))?;
            if seen_raw.insert(raw.clone()) {
                requested.push(RequestedEntry {
                    raw: raw.clone(),
                    abs,
                });
            }
        }
        let index = Arc::new(Mutex::new(WatchIndex::default()));
        let pending_changes = Arc::new(Mutex::new(PendingChanges::default()));
        // Open and poll /proc/self/mountinfo before the first read in `rearm` so no mount
        // between startup and the initial read can fall through the cracks.
        let mount_watch = Arc::new(MountWatch::open());
        let callback_index = Arc::clone(&index);
        let callback_pending = Arc::clone(&pending_changes);
        let callback_mounts = Arc::clone(&mount_watch);
        let (tx, changed) = mpsc::channel(1);
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if matches!(event, Ok(ref e) if matches!(e.kind, EventKind::Access(_))) {
                return;
            }
            // Check mount-table changes off-lock before `classify_event`; zero disk read unless changed.
            let mount_changed = callback_mounts.poll_changed();
            let effect = {
                let mut guard = callback_index.lock().expect("watch index");
                classify_event(&event, &mut guard)
            };
            let effect = match effect {
                EventEffect::Ignore => EventEffect::Ignore,
                EventEffect::Resync => EventEffect::Resync,
                EventEffect::Paths(_) if mount_changed => EventEffect::Resync,
                EventEffect::Paths(_) if event.as_ref().is_ok_and(event_hits_hard_linked_file) => {
                    EventEffect::Resync
                }
                other => other,
            };
            match effect {
                EventEffect::Ignore => {}
                EventEffect::Resync => {
                    let mut pending = callback_pending.lock().expect("watch pending");
                    pending.resync = true;
                    let _ = tx.try_send(());
                }
                EventEffect::Paths(matched) => {
                    let mut pending = callback_pending.lock().expect("watch pending");
                    if !pending.resync {
                        pending.paths.extend(matched);
                    }
                    let _ = tx.try_send(());
                }
            }
        })
        .map_err(|e| format!("native filesystem notifications are unavailable: {e}"))?;
        let mut watch = Self {
            watcher,
            requested,
            index,
            pending_changes,
            watched: BTreeMap::new(),
            last_targets: Vec::new(),
            last_links: BTreeSet::new(),
            mount_watch,
            aliased_mount_parents: BTreeSet::new(),
            armed: false,
            guard,
            changed,
            pending: false,
        };
        watch.rearm(true)?;
        Ok(watch)
    }

    /// Resolves every requested path again and watches the directories that can change what
    /// it reads: its target, every existing ancestor of the path and of the target, and the
    /// directory holding each link on the way. Returns true when any structural target, link,
    /// or watched directory identity changed since the previous arm (forcing a full resync).
    fn rearm(&mut self, rescan_symlinks: bool) -> Result<bool, String> {
        let mount_changed_during_rearm = self
            .mount_watch
            .refresh_if_changed(&mut self.aliased_mount_parents);
        let mut index = WatchIndex::default();
        let mut directories = BTreeSet::new();
        let mut resolved_targets = Vec::with_capacity(self.requested.len());
        for entry in &self.requested {
            self.guard.check(&entry.abs)?;
            directories.extend(existing_ancestors(&entry.abs));
            // The links themselves are interests too: repointing one raises its event in the
            // directory that holds it, and that event must rearm the watch.
            let entry_links = traversed_links(&entry.abs);
            for link in &entry_links {
                directories.extend(link.parent().map(Path::to_path_buf));
                index.links.insert(link.clone());
            }
            // A path that is gone, or a link whose target is gone, keeps its parent watched.
            let target = match entry.abs.canonicalize() {
                Ok(target) => {
                    self.guard.check(&target)?;
                    if target.is_dir() {
                        directories.insert(target.clone());
                    }
                    directories.extend(existing_ancestors(&target));
                    Some(target)
                }
                Err(_) => None,
            };
            let is_dir = target.as_deref().is_some_and(Path::is_dir);
            let via_link =
                !entry_links.is_empty() || target.as_deref() != Some(entry.abs.as_path());
            let contains_aliased_mount = is_dir
                && target
                    .as_deref()
                    .is_some_and(|t| self.aliased_mount_parents.contains(t));
            resolved_targets.push((entry.raw.clone(), target.clone()));
            let idx = index.entries.len();
            index.entries.push(ResolvedEntry {
                raw: entry.raw.clone(),
                abs: entry.abs.clone(),
                target: target.clone(),
                is_dir,
                via_link,
                contains_symlink: false,
                contains_aliased_mount,
                scanned_epoch: 0,
                dirty_epoch: u64::from(is_dir),
            });
            index
                .by_interest
                .entry(entry.abs.clone())
                .or_default()
                .push(idx);
            if is_dir {
                index.dir_interests.insert(entry.abs.clone());
                index
                    .dir_by_path
                    .entry(entry.abs.clone())
                    .or_default()
                    .push(idx);
            }
            if let Some(target) = target {
                if target != entry.abs {
                    index
                        .by_interest
                        .entry(target.clone())
                        .or_default()
                        .push(idx);
                }
                if is_dir {
                    index.dir_interests.insert(target.clone());
                    if target != entry.abs {
                        index.dir_by_path.entry(target).or_default().push(idx);
                    }
                }
            }
        }

        let mut structural_change = self.armed && mount_changed_during_rearm;
        if self.armed && (resolved_targets != self.last_targets || index.links != self.last_links) {
            structural_change = true;
        }
        self.last_targets = resolved_targets;
        self.last_links = index.links.clone();

        let mut new_watched = BTreeMap::new();
        for (path, identity) in &self.watched {
            if !directories.contains(path) {
                let _ = self.watcher.unwatch(path);
                if self.armed {
                    structural_change = true;
                }
            } else {
                new_watched.insert(path.clone(), *identity);
            }
        }
        for directory in directories {
            self.guard.check(&directory)?;
            let metadata = std::fs::metadata(&directory).map_err(|e| e.to_string())?;
            let identity = (metadata.dev(), metadata.ino());
            if new_watched.get(&directory) == Some(&identity) {
                continue;
            }
            if self.armed {
                structural_change = true;
            }
            self.watcher
                .watch(&directory, RecursiveMode::NonRecursive)
                .map_err(|e| format!("cannot watch {}: {e}", directory.display()))?;
            new_watched.insert(directory, identity);
        }
        index.has_aliased_watched_dir = has_duplicate_watched_inode(&new_watched, &index.links);
        self.watched = new_watched;
        self.armed = true;

        let to_scan: Vec<(usize, Option<PathBuf>, u64)> = {
            let mut guard = self.index.lock().expect("watch index");
            carry_symlink_state(
                &guard.entries,
                &mut index.entries,
                rescan_symlinks || structural_change,
            );
            let dirty = index
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.is_dir && entry.symlink_dirty())
                .map(|(idx, entry)| (idx, entry.target.clone(), entry.dirty_epoch))
                .collect();
            *guard = index;
            dirty
        };
        if !to_scan.is_empty() {
            // Scan only dirty folders off-lock; commit each result only if its counter stayed unchanged.
            let scanned: Vec<(usize, Option<PathBuf>, u64, bool)> = to_scan
                .into_iter()
                .map(|(idx, target, epoch)| {
                    let has_link = target.as_deref().map_or(true, dir_contains_symlink);
                    (idx, target, epoch, has_link)
                })
                .collect();
            let mut guard = self.index.lock().expect("watch index");
            commit_symlink_scans(&mut guard.entries, &scanned);
        }
        Ok(structural_change)
    }

    pub async fn changed(&mut self) -> Result<FileWatchBatch, String> {
        if !self.pending {
            self.changed
                .recv()
                .await
                .ok_or("native filesystem watch ended")?;
            // Retain this bit if a lease renewal wins the worker's select while
            // coalescing, so cancellation cannot consume and lose an event.
            self.pending = true;
        }
        // A fixed window bounds latency even when writes never stop. Draining the 1-slot
        // channel and pending set under the same mutex as the callback ensures no path or
        // wakeup can be lost between coalescing windows.
        tokio::time::sleep(COALESCE).await;
        let (resync, paths) = {
            let mut pending = self.pending_changes.lock().expect("watch pending");
            while self.changed.try_recv().is_ok() {}
            let resync = pending.resync;
            let paths = std::mem::take(&mut pending.paths);
            pending.resync = false;
            (resync, paths)
        };
        self.pending = false;
        let structural_change = self.rearm(resync)?;
        if resync || structural_change || paths.is_empty() {
            Ok(FileWatchBatch::Resync)
        } else {
            Ok(FileWatchBatch::Paths(paths.into_iter().collect()))
        }
    }
}

/// Copies cached symlink-presence state and dirty counters from the live index into the
/// replacement index under the index mutex. On rescan/structural change (`force_dirty`),
/// every directory's counter stays ahead of `scanned_epoch` so `rearm` refreshes it off-lock.
fn carry_symlink_state(live: &[ResolvedEntry], next: &mut [ResolvedEntry], force_dirty: bool) {
    for entry in next.iter_mut().filter(|e| e.is_dir) {
        if let Some(prev) = live
            .iter()
            .find(|o| o.is_dir && o.raw == entry.raw && o.target == entry.target)
        {
            entry.contains_symlink = prev.contains_symlink;
            entry.scanned_epoch = prev.scanned_epoch;
            entry.dirty_epoch = if force_dirty {
                prev.dirty_epoch.max(prev.scanned_epoch).saturating_add(1)
            } else {
                prev.dirty_epoch
            };
        }
    }
}

/// Applies off-lock directory symlink scan results only for entries whose `dirty_epoch` has
/// not advanced while the scan ran, so no concurrent mark from `classify_event` is lost.
fn commit_symlink_scans(
    entries: &mut [ResolvedEntry],
    scanned: &[(usize, Option<PathBuf>, u64, bool)],
) {
    for (idx, target, epoch, has_link) in scanned {
        if let Some(entry) = entries.get_mut(*idx) {
            if entry.is_dir && &entry.target == target && entry.dirty_epoch == *epoch {
                entry.contains_symlink = *has_link;
                entry.scanned_epoch = *epoch;
            }
        }
    }
}

/// Checks whether a directory contains any direct symlink entry by reading directory
/// entry names and types only (no `stat` of targets). Defaults to `true` on any read error.
fn dir_contains_symlink(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return true;
        };
        match entry.file_type() {
            Ok(kind) if kind.is_symlink() => return true,
            Ok(_) => {}
            Err(_) => return true,
        }
    }
    false
}

/// Adds watched directory entries matching `dir` to `matched`. Returns `true` if any
/// matched directory was reached through a symlink (forcing a full resync).
fn add_watched_dirs(index: &WatchIndex, dir: &Path, matched: &mut Vec<String>) -> bool {
    if let Some(indices) = index.dir_by_path.get(dir) {
        for &idx in indices {
            let entry = &index.entries[idx];
            if entry.via_link {
                return true;
            }
            matched.push(entry.raw.clone());
        }
    }
    false
}

/// Tracks Linux mount-table changes via `poll(POLLPRI | POLLERR, timeout=0)` on a kept
/// `/proc/self/mountinfo` descriptor without timers, falling back to full Resync if
/// `/proc/self/mountinfo` cannot be opened, polled, or read.
#[cfg(target_os = "linux")]
struct MountWatch {
    poll_fd: Mutex<Option<std::fs::File>>,
    changed: AtomicBool,
    unavailable: AtomicBool,
}

#[cfg(target_os = "linux")]
impl MountWatch {
    fn open() -> Self {
        match std::fs::File::open("/proc/self/mountinfo") {
            Ok(file) => {
                // Poll once before the first read so any mount between open and read stays visible.
                if poll_mountinfo_fd(&file).is_err() {
                    Self {
                        poll_fd: Mutex::new(None),
                        changed: AtomicBool::new(false),
                        unavailable: AtomicBool::new(true),
                    }
                } else {
                    Self {
                        poll_fd: Mutex::new(Some(file)),
                        changed: AtomicBool::new(true),
                        unavailable: AtomicBool::new(false),
                    }
                }
            }
            Err(_) => Self {
                poll_fd: Mutex::new(None),
                changed: AtomicBool::new(false),
                unavailable: AtomicBool::new(true),
            },
        }
    }

    fn poll_changed(&self) -> bool {
        if self.unavailable.load(Ordering::Acquire) {
            return true;
        }
        let polled = {
            let guard = self.poll_fd.lock().expect("mountinfo poll_fd");
            match guard.as_ref() {
                Some(file) => match poll_mountinfo_fd(file) {
                    Ok(changed) => changed,
                    Err(()) => {
                        self.unavailable.store(true, Ordering::Release);
                        return true;
                    }
                },
                None => {
                    self.unavailable.store(true, Ordering::Release);
                    return true;
                }
            }
        };
        if polled {
            self.changed.store(true, Ordering::Release);
            return true;
        }
        self.changed.load(Ordering::Acquire)
    }

    /// Re-reads `/proc/self/mountinfo` only when a change was flagged or polled.
    /// Returns `true` when mountinfo changed since the last read (whether polled earlier by the
    /// callback or right now) or when `/proc/self/mountinfo` is unavailable.
    fn refresh_if_changed(&self, parents: &mut BTreeSet<PathBuf>) -> bool {
        if self.unavailable.load(Ordering::Acquire) {
            return true;
        }
        let polled = {
            let guard = self.poll_fd.lock().expect("mountinfo poll_fd");
            match guard.as_ref() {
                Some(file) => match poll_mountinfo_fd(file) {
                    Ok(changed) => changed,
                    Err(()) => {
                        self.unavailable.store(true, Ordering::Release);
                        return true;
                    }
                },
                None => {
                    self.unavailable.store(true, Ordering::Release);
                    return true;
                }
            }
        };
        let needed = self.changed.swap(false, Ordering::AcqRel) || polled;
        if !needed {
            return false;
        }
        match std::fs::read_to_string("/proc/self/mountinfo") {
            Ok(text) => {
                *parents = parse_aliased_mount_parents(&text);
                needed
            }
            Err(_) => {
                self.unavailable.store(true, Ordering::Release);
                true
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn poll_mountinfo_fd(file: &std::fs::File) -> Result<bool, ()> {
    use std::os::unix::io::AsRawFd;
    let mut pfd = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLPRI | libc::POLLERR,
        revents: 0,
    };
    loop {
        // SAFETY: `pfd` is a valid stack-allocated `pollfd` for an open `File`.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        if rc < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(());
        }
        if rc == 0 {
            return Ok(false);
        }
        if (pfd.revents & libc::POLLNVAL) != 0 {
            return Err(());
        }
        return Ok((pfd.revents & (libc::POLLPRI | libc::POLLERR)) != 0);
    }
}

#[cfg(not(target_os = "linux"))]
struct MountWatch;

#[cfg(not(target_os = "linux"))]
impl MountWatch {
    fn open() -> Self {
        Self
    }

    fn poll_changed(&self) -> bool {
        false
    }

    fn refresh_if_changed(&self, _parents: &mut BTreeSet<PathBuf>) -> bool {
        false
    }
}

/// Unescapes Linux `/proc/self/mountinfo` octal escape sequences (such as `\040` for space
/// and `\134` for backslash) back into the raw Unix path.
fn unescape_mountinfo_path(raw: &str) -> PathBuf {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && (b'0'..=b'3').contains(&bytes[i + 1])
            && (b'0'..=b'7').contains(&bytes[i + 2])
            && (b'0'..=b'7').contains(&bytes[i + 3])
        {
            let val =
                ((bytes[i + 1] - b'0') << 6) | ((bytes[i + 2] - b'0') << 3) | (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

/// Parses `/proc/self/mountinfo` text and returns the parent directories of every mount point
/// whose device number (`major:minor`, field 3) appears in more than one line. Ordinary single
/// mounts (unique `major:minor`) are excluded so `/` and unrelated parents stay scoped.
fn parse_aliased_mount_parents(text: &str) -> BTreeSet<PathBuf> {
    let mut entries: Vec<(&str, &str)> = Vec::new();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for line in text.lines() {
        let mut fields = line.split(' ');
        let Some(_mount_id) = fields.next() else {
            continue;
        };
        let Some(_parent_id) = fields.next() else {
            continue;
        };
        let Some(dev) = fields.next() else {
            continue;
        };
        let Some(_root) = fields.next() else {
            continue;
        };
        let Some(mount_point) = fields.next() else {
            continue;
        };
        *counts.entry(dev).or_insert(0) += 1;
        entries.push((dev, mount_point));
    }
    let mut parents = BTreeSet::new();
    for (dev, mount_point) in entries {
        if counts.get(dev).copied().unwrap_or(0) > 1 {
            let path = unescape_mountinfo_path(mount_point);
            if let Some(parent) = path.parent() {
                parents.insert(parent.to_path_buf());
            }
        }
    }
    parents
}

/// True when two distinct non-symlink watched directories share `(dev, ino)` (such as a bind
/// mount). Linux inotify uses one watch descriptor for both paths, so an event may name only one
/// of them; every non-ignored event therefore falls back to Resync.
fn has_duplicate_watched_inode(
    watched: &BTreeMap<PathBuf, (u64, u64)>,
    links: &BTreeSet<PathBuf>,
) -> bool {
    let mut seen = BTreeSet::new();
    for (path, &identity) in watched {
        if links
            .iter()
            .any(|link| path == link || path.starts_with(link))
        {
            continue;
        }
        if !seen.insert(identity) {
            return true;
        }
    }
    false
}

/// Runs off-lock after `classify_event` produces `Paths`: if any reported non-directory path has
/// more than one hard link (`nlink > 1`), another watched folder may display the same inode's
/// size/date/permissions. A missing path on a content/metadata modification also resyncs in case
/// the file was replaced before the stat ran.
fn event_hits_hard_linked_file(event: &notify::Event) -> bool {
    let missing_is_resync = matches!(
        event.kind,
        EventKind::Modify(
            ModifyKind::Data(_) | ModifyKind::Metadata(_) | ModifyKind::Any | ModifyKind::Other
        ) | EventKind::Any
            | EventKind::Other
    );
    for path in &event.paths {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                if !meta.is_dir() && meta.nlink() > 1 {
                    return true;
                }
            }
            Err(_) => {
                if missing_is_resync {
                    return true;
                }
            }
        }
    }
    false
}

fn classify_event(event: &notify::Result<notify::Event>, index: &mut WatchIndex) -> EventEffect {
    let event = match event {
        Ok(event) if matches!(event.kind, EventKind::Access(_)) => return EventEffect::Ignore,
        Ok(event) => event,
        // Overflow/backend errors require a resync of every interest, never a partial view.
        Err(_) => return EventEffect::Resync,
    };
    if event.need_rescan() || event.paths.is_empty() {
        return EventEffect::Resync;
    }
    // Creating, removing, or renaming an entry inside a directory updates that directory's
    // own mtime, which appears in the listing of the directory above it; Linux emits no
    // separate notification on the parent directory for that mtime update.
    let changes_dir_mtime = matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Name(_))
            | EventKind::Any
            | EventKind::Other
    );
    let mut matched = Vec::new();
    let mut dirty_dirs = Vec::new();
    for path in &event.paths {
        if index.links.iter().any(|link| {
            path == link || link.starts_with(path) || path.parent() == Some(link.as_path())
        }) {
            return EventEffect::Resync;
        }
        // Even if the intermediate directory (`path.parent()`) is not watched itself
        // (e.g. an open file `/a/b/f` and ancestor `/a` are watched while `/a/b` is folded),
        // an entry change inside `/a/b` updates `/a/b`'s mtime in `/a`'s listing.
        if changes_dir_mtime {
            if let Some(grandparent) = path.parent().and_then(Path::parent) {
                if add_watched_dirs(index, grandparent, &mut matched) {
                    return EventEffect::Resync;
                }
            }
        }
        for (interest, indices) in &index.by_interest {
            if path == interest {
                if index.dir_interests.contains(interest) && changes_dir_mtime {
                    return EventEffect::Resync;
                }
                for &idx in indices {
                    let entry = &index.entries[idx];
                    if entry.via_link {
                        return EventEffect::Resync;
                    }
                    matched.push(entry.raw.clone());
                }
            } else if interest.starts_with(path) {
                return EventEffect::Resync;
            } else if path.parent() == Some(interest.as_path()) {
                for &idx in indices {
                    let entry = &index.entries[idx];
                    if entry.via_link {
                        return EventEffect::Resync;
                    }
                    matched.push(entry.raw.clone());
                    if changes_dir_mtime && entry.is_dir {
                        dirty_dirs.push(idx);
                        if let Some(parent) = entry.abs.parent() {
                            if add_watched_dirs(index, parent, &mut matched) {
                                return EventEffect::Resync;
                            }
                        }
                    }
                }
            }
        }
    }
    if matched.is_empty() {
        return EventEffect::Ignore;
    }
    if index.has_aliased_watched_dir {
        return EventEffect::Resync;
    }
    for idx in dirty_dirs {
        index.entries[idx].dirty_epoch = index.entries[idx].dirty_epoch.saturating_add(1);
    }
    // A watched folder that contains a symlink (or changed since its last off-lock scan) or an
    // aliased mount point may display target metadata for an entry modified elsewhere, so include
    // it without doing any disk I/O on the notify callback thread.
    for entry in &index.entries {
        if entry.is_dir
            && (entry.contains_symlink || entry.symlink_dirty() || entry.contains_aliased_mount)
            && !matched.iter().any(|p| p == &entry.raw)
        {
            matched.push(entry.raw.clone());
        }
    }
    EventEffect::Paths(matched)
}

/// The links on the way to `path`, whatever their depth and including those reached through
/// another link: repointing one of them changes what the path reads without any event in the
/// directories watched below it.
fn traversed_links(path: &Path) -> BTreeSet<PathBuf> {
    // The longest chain the system itself follows (`MAXSYMLINKS`).
    const MAX_LINKS: usize = 40;
    let mut links = BTreeSet::new();
    let mut resolved = PathBuf::new();
    let mut pending: VecDeque<PathBuf> = path
        .components()
        .map(|part| PathBuf::from(part.as_os_str()))
        .collect();
    let mut followed = 0;
    while let Some(part) = pending.pop_front() {
        if part == Path::new("/") {
            resolved = part;
            continue;
        }
        if part == Path::new("..") {
            resolved.pop();
            continue;
        }
        if part == Path::new(".") {
            continue;
        }
        let next = resolved.join(&part);
        let Ok(metadata) = std::fs::symlink_metadata(&next) else {
            break;
        };
        if !metadata.file_type().is_symlink() {
            resolved = next;
            continue;
        }
        followed += 1;
        let Ok(target) = std::fs::read_link(&next) else {
            break;
        };
        if followed > MAX_LINKS {
            break;
        }
        links.insert(next);
        for part in target.components().rev() {
            pending.push_front(PathBuf::from(part.as_os_str()));
        }
    }
    links
}

/// Renaming a directory is reported only in the directory that holds it, so every ancestor
/// is watched, not just the nearest: that is how a moved tree and its recreation are noticed.
fn existing_ancestors(path: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    path.ancestors()
        .skip(1)
        .filter(|parent| parent.is_dir())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn native_watch_coalesces_atomic_replacement_and_rearms_a_directory() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let dir = root.join("open");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note");
        std::fs::write(&file, "before").unwrap();
        let dir_str = dir.display().to_string();
        let file_str = file.display().to_string();
        let mut watch =
            FileWatch::new(&[dir_str.clone(), file_str.clone()], StateGuard::default()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(60), watch.changed())
                .await
                .is_err()
        );
        std::fs::write(dir.join("swap"), "after").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(5), watch.changed())
                .await
                .is_err()
        );
        std::fs::rename(dir.join("swap"), &file).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(200), watch.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch, FileWatchBatch::Paths(vec![dir_str, file_str]));
        assert!(
            tokio::time::timeout(Duration::from_millis(60), watch.changed())
                .await
                .is_err()
        );
        std::fs::remove_dir_all(&dir).unwrap();
        let removed = tokio::time::timeout(Duration::from_millis(200), watch.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(removed, FileWatchBatch::Resync);
        std::fs::create_dir(&dir).unwrap();
        let recreated = tokio::time::timeout(Duration::from_millis(200), watch.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recreated, FileWatchBatch::Resync);
        std::fs::write(&file, "recreated").unwrap();
        let restored = tokio::time::timeout(Duration::from_millis(200), watch.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored, FileWatchBatch::Resync);
        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_reports_changed_folder_and_parent_on_entry_change_but_only_folder_on_rewrite(
    ) {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let a = root.join("a");
        let b = a.join("b");
        let c = b.join("c");
        std::fs::create_dir_all(&c).unwrap();
        let existing = b.join("existing.txt");
        std::fs::write(&existing, "v0").unwrap();

        let (a_s, b_s, c_s) = (
            a.display().to_string(),
            b.display().to_string(),
            c.display().to_string(),
        );
        let mut watch = FileWatch::new(
            &[a_s.clone(), b_s.clone(), c_s.clone()],
            StateGuard::default(),
        )
        .unwrap();

        // Wait a tick so b's mtime advances cleanly on create.
        let mtime_before = std::fs::metadata(&b).unwrap().modified().unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;

        // Creating a new file in /a/b updates /a/b's mtime shown in /a: both /a and /a/b must be named, never /a/b/c.
        let created_file = b.join("new.txt");
        std::fs::write(&created_file, "hello").unwrap();
        let mtime_after = std::fs::metadata(&b).unwrap().modified().unwrap();
        assert!(
            mtime_after >= mtime_before,
            "creating a file inside /a/b updates /a/b mtime"
        );
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("create event")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![a_s.clone(), b_s.clone()]),
            "new file in /a/b notifies /a/b and parent /a, not /a/b/c"
        );

        // Rewriting an existing file in /a/b in place does not change /a/b's mtime: only /a/b is named.
        std::fs::write(&existing, "v1-updated").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("rewrite event")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![b_s.clone()]),
            "rewriting an existing file in /a/b notifies only /a/b, not /a or /a/b/c"
        );

        // Renaming a file inside /a/b notifies /a/b and parent /a.
        let renamed_file = b.join("renamed.txt");
        std::fs::rename(&created_file, &renamed_file).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("rename event")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![a_s.clone(), b_s.clone()]),
            "renaming inside /a/b notifies /a/b and parent /a"
        );

        // Removing a file inside /a/b notifies /a/b and parent /a.
        std::fs::remove_file(&renamed_file).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("remove event")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![a_s.clone(), b_s.clone()]),
            "removing inside /a/b notifies /a/b and parent /a"
        );

        // Creating a file in upper folder /a does not notify /a/b or /a/b/c.
        std::fs::write(a.join("top.txt"), "top").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("upper create event")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![a_s.clone()]),
            "creating in /a notifies only /a (root is not watched)"
        );

        // Multiple changes across /a and /a/b/c inside the coalesce window + mid-coalesce cancellation lose no path.
        std::fs::write(a.join("top.txt"), "top-v2").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(5), watch.changed())
                .await
                .is_err(),
            "cancel mid-coalesce"
        );
        std::fs::write(c.join("deep.txt"), "deep").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("coalesced after cancel")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![a_s, b_s, c_s]),
            "both /a rewrite and /a/b/c create (plus parent /a/b) are retained across cancel"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_preserves_trailing_slash_on_scoped_paths() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let a = root.join("a");
        let b = a.join("b");
        let unrelated = root.join("unrelated");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(&unrelated).unwrap();
        let existing = b.join("note.txt");
        std::fs::write(&existing, "v0").unwrap();

        let a_slash = format!("{}/", a.display());
        let b_slash = format!("{}/", b.display());
        let unrelated_slash = format!("{}/", unrelated.display());
        let mut watch = FileWatch::new(
            &[a_slash.clone(), b_slash.clone(), unrelated_slash],
            StateGuard::default(),
        )
        .unwrap();

        // Creating a file inside /a/b/ notifies both /a/b/ and parent /a/ with exact requested strings.
        std::fs::write(b.join("added.txt"), "1").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("create event")
            .unwrap();
        match batch {
            FileWatchBatch::Paths(paths) => {
                let got: BTreeSet<String> = paths.into_iter().collect();
                let expected: BTreeSet<String> =
                    [a_slash.clone(), b_slash.clone()].into_iter().collect();
                assert_eq!(
                    got, expected,
                    "create inside /a/b/ notifies /a/b/ and parent /a/ verbatim"
                );
            }
            other => panic!("expected Paths batch, got {other:?}"),
        }

        // Rewriting an existing file inside /a/b/ notifies only /a/b/ verbatim.
        std::fs::write(&existing, "v1").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("rewrite event")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![b_slash]),
            "in-place rewrite inside /a/b/ notifies only /a/b/ verbatim"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_notifies_grandparent_dir_when_open_file_is_replaced_in_unwatched_subfolder(
    ) {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let a = root.join("a");
        let b = a.join("b");
        let other = root.join("other");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let file = b.join("f.txt");
        std::fs::write(&file, "v0").unwrap();

        let (a_s, file_s, other_s) = (
            a.display().to_string(),
            file.display().to_string(),
            other.display().to_string(),
        );
        // Watch /a, /other, and open file /a/b/f.txt — NOT the intermediate folder /a/b.
        let mut watch = FileWatch::new(
            &[a_s.clone(), file_s.clone(), other_s],
            StateGuard::default(),
        )
        .unwrap();

        // Atomic replacement of f.txt changes /a/b's mtime in /a's listing, so both /a and /a/b/f.txt must be named (not /other).
        let swap = b.join("f.txt.swap");
        std::fs::write(&swap, "v1").unwrap();
        std::fs::rename(&swap, &file).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("atomic replace event")
            .unwrap();
        match batch {
            FileWatchBatch::Paths(paths) => {
                let got: BTreeSet<String> = paths.into_iter().collect();
                let expected: BTreeSet<String> = [a_s, file_s.clone()].into_iter().collect();
                assert_eq!(
                    got, expected,
                    "replacing /a/b/f.txt notifies both /a/b/f.txt and ancestor /a even when /a/b is not watched"
                );
            }
            other => panic!("expected Paths batch, got {other:?}"),
        }

        // In-place rewrite of f.txt does not change /a/b's mtime, so only /a/b/f.txt is named.
        std::fs::write(&file, "v2").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("in-place rewrite event")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![file_s]),
            "in-place rewrite of /a/b/f.txt notifies only the file, not /a or /other"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_notifies_link_holder_when_file_target_changes() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let dir = root.join("dir");
        let other = root.join("other");
        let unrelated = root.join("unrelated");
        for d in [&dir, &other, &unrelated] {
            std::fs::create_dir_all(d).unwrap();
        }
        let target_file = other.join("target.txt");
        std::fs::write(&target_file, "v0").unwrap();
        let link_file = dir.join("link.txt");
        std::os::unix::fs::symlink(&target_file, &link_file).unwrap();

        let (root_s, dir_s, link_file_s, unrelated_s) = (
            root.display().to_string(),
            dir.display().to_string(),
            link_file.display().to_string(),
            unrelated.display().to_string(),
        );
        let mut watch = FileWatch::new(
            &[root_s, dir_s, link_file_s, unrelated_s],
            StateGuard::default(),
        )
        .unwrap();

        // 1a. Link to file: target rewritten -> full Resync (entry reached through a symlink).
        std::fs::write(&target_file, "v1-longer").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("target file rewrite")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Resync,
            "rewriting symlinked file forces full resync"
        );

        // 1b. Link to file: target permissions changed -> full Resync.
        std::fs::set_permissions(&target_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("target file chmod")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Resync,
            "chmod on symlinked file forces full resync"
        );

        // 1c. Link to file: target atomically replaced -> full Resync.
        let swap = other.join("target.swap");
        std::fs::write(&swap, "v2-replaced").unwrap();
        std::fs::rename(&swap, &target_file).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("target file replace")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Resync,
            "replacing symlinked file forces full resync"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_notifies_link_holder_when_dir_target_changes() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let top = root.join("top");
        let real_dir = root.join("real/dir");
        let unrelated = root.join("unrelated");
        for d in [&top, &real_dir, &unrelated] {
            std::fs::create_dir_all(d).unwrap();
        }
        let link_dir = top.join("link_dir");
        std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();

        let (root_s, top_s, link_dir_s, unrelated_s) = (
            root.display().to_string(),
            top.display().to_string(),
            link_dir.display().to_string(),
            unrelated.display().to_string(),
        );
        let mut watch = FileWatch::new(
            &[root_s, top_s, link_dir_s, unrelated_s],
            StateGuard::default(),
        )
        .unwrap();

        // 2a. Link to folder: target permissions changed -> full Resync.
        std::fs::set_permissions(&real_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("target dir chmod")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Resync,
            "chmod on symlinked folder forces full resync"
        );
        std::fs::set_permissions(&real_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("restore perms")
            .unwrap();

        // 2b. Link to folder: target mtime changed (`touch -m`) -> full Resync.
        let status = std::process::Command::new("touch")
            .arg("-m")
            .arg(&real_dir)
            .status()
            .expect("touch -m");
        assert!(status.success());
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("target dir mtime")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Resync,
            "mtime change on symlinked folder forces full resync"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_resyncs_on_aliased_dir_and_nested_link_target_change() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let real = root.join("real");
        let other = root.join("other");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let target = other.join("t.txt");
        std::fs::write(&target, "v0").unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        std::os::unix::fs::symlink(&target, real.join("link.txt")).unwrap();
        let alias_link = alias.join("link.txt");

        let mut watch = FileWatch::new(
            &[
                real.display().to_string(),
                alias.display().to_string(),
                alias_link.display().to_string(),
            ],
            StateGuard::default(),
        )
        .unwrap();

        // Rewriting /other/t.txt hits /alias/link.txt (reached through symlinks) -> full Resync
        // so /real, /alias, and /alias/link.txt all refresh.
        std::fs::write(&target, "v1-updated").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("aliased nested link rewrite")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Resync,
            "rewriting target of /alias/link.txt must resync so /real is refreshed too"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_notifies_folder_containing_unwatched_symlink() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let a = root.join("a");
        let b = a.join("b");
        let c = b.join("c");
        std::fs::create_dir_all(&c).unwrap();
        let out_log = b.join("out.log");
        std::fs::write(&out_log, "v0").unwrap();
        let latest = a.join("latest.txt");
        std::os::unix::fs::symlink("b/out.log", &latest).unwrap();

        let (root_s, a_s, b_s, c_s) = (
            root.display().to_string(),
            a.display().to_string(),
            b.display().to_string(),
            c.display().to_string(),
        );
        // Column view watches /root, /a, /a/b, /a/b/c — /a/latest.txt is NOT watched.
        let mut watch = FileWatch::new(
            &[root_s, a_s.clone(), b_s.clone(), c_s],
            StateGuard::default(),
        )
        .unwrap();

        // Rewriting /a/b/out.log must notify both /a/b and /a (because /a contains a symlink),
        // without re-listing /root or /a/b/c.
        std::fs::write(&out_log, "v1-longer").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("rewrite with unwatched symlink in /a")
            .unwrap();
        match batch {
            FileWatchBatch::Paths(paths) => {
                let got: BTreeSet<String> = paths.into_iter().collect();
                let expected: BTreeSet<String> = [a_s.clone(), b_s.clone()].into_iter().collect();
                assert_eq!(
                    got, expected,
                    "watched folder /a containing an unwatched symlink is named on rewrites in /a/b"
                );
            }
            other => panic!("expected Paths batch, got {other:?}"),
        }

        // After removing the symlink from /a, /a is re-checked once and no longer named on rewrites.
        std::fs::remove_file(&latest).unwrap();
        let _ = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("remove symlink in /a")
            .unwrap();

        std::fs::write(&out_log, "v2-no-link").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("rewrite after removing symlink")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Paths(vec![b_s.clone()]),
            "after symlink removal, /a is no longer named on in-place rewrites in /a/b"
        );

        // Creating a symlink back in /a marks /a dirty and re-enables naming /a on rewrites.
        std::os::unix::fs::symlink("b/out.log", &latest).unwrap();
        let _ = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("recreate symlink in /a")
            .unwrap();

        std::fs::write(&out_log, "v3-link-back").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("rewrite after recreating symlink")
            .unwrap();
        match batch {
            FileWatchBatch::Paths(paths) => {
                let got: BTreeSet<String> = paths.into_iter().collect();
                let expected: BTreeSet<String> = [a_s, b_s].into_iter().collect();
                assert_eq!(
                    got, expected,
                    "after recreating symlink in /a, /a is named again on rewrites in /a/b"
                );
            }
            other => panic!("expected Paths batch, got {other:?}"),
        }

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn symlink_epoch_swap_and_commit_never_drop_concurrent_dirty_marks() {
        let dir_a = PathBuf::from("/nonexistent/watch-epoch-a");
        let dir_b = PathBuf::from("/nonexistent/watch-epoch-b");
        let make_entry = |p: &PathBuf, contains: bool, scanned: u64, dirty: u64| ResolvedEntry {
            raw: p.display().to_string(),
            abs: p.clone(),
            target: Some(p.clone()),
            is_dir: true,
            via_link: false,
            contains_symlink: contains,
            contains_aliased_mount: false,
            scanned_epoch: scanned,
            dirty_epoch: dirty,
        };

        // 1. carry_symlink_state preserves (contains, scanned, dirty) on normal rearm, and forces dirty on rescan.
        let live = vec![
            make_entry(&dir_a, true, 3, 3),
            make_entry(&dir_b, false, 1, 2),
        ];
        let mut next = vec![
            make_entry(&dir_a, false, 0, 1),
            make_entry(&dir_b, false, 0, 1),
        ];
        carry_symlink_state(&live, &mut next, false);
        assert!(next[0].contains_symlink && !next[0].symlink_dirty() && next[0].dirty_epoch == 3);
        assert!(!next[1].contains_symlink && next[1].symlink_dirty() && next[1].dirty_epoch == 2);

        let mut after_rescan = vec![
            make_entry(&dir_a, false, 0, 1),
            make_entry(&dir_b, false, 0, 1),
        ];
        carry_symlink_state(&live, &mut after_rescan, true);
        assert!(after_rescan[0].symlink_dirty() && after_rescan[0].dirty_epoch == 4);
        assert!(after_rescan[1].symlink_dirty() && after_rescan[1].dirty_epoch == 3);

        // 2. classify_event never touches disk: a dirty folder on a nonexistent path is conservatively included.
        let mut index = WatchIndex::default();
        index.entries.push(make_entry(&dir_a, false, 1, 2)); // dirty
        index.entries.push(make_entry(&dir_b, false, 1, 1)); // clean
        index.by_interest.insert(dir_a.clone(), vec![0]);
        index.by_interest.insert(dir_b.clone(), vec![1]);
        index.dir_by_path.insert(dir_a.clone(), vec![0]);
        index.dir_by_path.insert(dir_b.clone(), vec![1]);
        index.dir_interests.insert(dir_a.clone());
        index.dir_interests.insert(dir_b.clone());
        let edit_b = notify::Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(dir_b.join("f.txt"));
        match classify_event(&Ok(edit_b), &mut index) {
            EventEffect::Paths(paths) => {
                let got: BTreeSet<String> = paths.into_iter().collect();
                let expected: BTreeSet<String> =
                    [dir_a.display().to_string(), dir_b.display().to_string()]
                        .into_iter()
                        .collect();
                assert_eq!(got, expected, "dirty dir_a included without disk I/O");
            }
            other => panic!("expected Paths, got {other:?}"),
        }

        // 3. commit_symlink_scans commits matching epoch and rejects stale scan if dirty_epoch moved concurrently.
        let mut committed = vec![
            make_entry(&dir_a, false, 1, 2),
            make_entry(&dir_b, false, 1, 3), // advanced from 2 -> 3 during off-lock scan
        ];
        commit_symlink_scans(
            &mut committed,
            &[
                (0, Some(dir_a.clone()), 2, true),
                (1, Some(dir_b.clone()), 2, false),
            ],
        );
        assert!(committed[0].contains_symlink && !committed[0].symlink_dirty());
        assert!(
            committed[1].symlink_dirty(),
            "stale scan result must not clear a concurrent dirty_epoch bump"
        );
    }

    #[test]
    fn classify_event_resyncs_on_any_or_other_event_on_watched_dir() {
        let dir_a = PathBuf::from("/tmp/any-other-a");
        let mut index = WatchIndex::default();
        index.entries.push(ResolvedEntry {
            raw: dir_a.display().to_string(),
            abs: dir_a.clone(),
            target: Some(dir_a.clone()),
            is_dir: true,
            via_link: false,
            contains_symlink: false,
            contains_aliased_mount: false,
            scanned_epoch: 0,
            dirty_epoch: 0,
        });
        index.by_interest.insert(dir_a.clone(), vec![0]);
        index.dir_by_path.insert(dir_a.clone(), vec![0]);
        index.dir_interests.insert(dir_a.clone());

        for kind in [EventKind::Any, EventKind::Other] {
            let event = notify::Event::new(kind).add_path(dir_a.clone());
            assert!(
                matches!(classify_event(&Ok(event), &mut index), EventEffect::Resync),
                "EventKind::{kind:?} on watched dir must resync"
            );
        }
    }

    #[tokio::test]
    async fn native_watch_resyncs_when_directory_holding_chained_link_is_renamed() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let (a, entry, aliases, aliases_old) = (
            root.join("releases/a"),
            root.join("entry"),
            root.join("aliases"),
            root.join("aliases.old"),
        );
        for dir in [&a, &entry, &aliases] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(a.join("note"), "before").unwrap();
        let selected = aliases.join("selected");
        let current = entry.join("current");
        std::os::unix::fs::symlink(&a, &selected).unwrap();
        std::os::unix::fs::symlink(&selected, &current).unwrap();

        let mut watch = FileWatch::new(
            &[current.join("note").display().to_string()],
            StateGuard::default(),
        )
        .unwrap();

        // Renaming the directory holding the middle link (/root/aliases -> /root/aliases.old)
        // must trigger Resync just as main did via interest.starts_with(path).
        std::fs::rename(&aliases, &aliases_old).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("renaming directory holding chained symlink must invalidate watch")
            .unwrap();
        assert_eq!(batch, FileWatchBatch::Resync);

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_chained_link_watches_only_link_parent_not_outer_ancestors() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let (releases_a, outer_mid_pub, work) = (
            root.join("releases/a"),
            root.join("outer/mid/pub"),
            root.join("work"),
        );
        for dir in [&releases_a, &outer_mid_pub, &work] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(releases_a.join("note"), "v0").unwrap();
        let selected = outer_mid_pub.join("selected");
        let current = work.join("current");
        std::os::unix::fs::symlink(&releases_a, &selected).unwrap();
        std::os::unix::fs::symlink(&selected, &current).unwrap();

        let watch = FileWatch::new(
            &[current.join("note").display().to_string()],
            StateGuard::default(),
        )
        .unwrap();

        assert!(
            watch.watched.contains_key(&outer_mid_pub),
            "parent directory holding the chained symlink is watched"
        );
        assert!(
            !watch.watched.contains_key(&root.join("outer/mid")),
            "outer ancestors of a chained symlink outside the requested/target paths are not watched (parity with main)"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_resyncs_when_hard_linked_file_is_rewritten() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let a = root.join("a");
        let b = a.join("b");
        std::fs::create_dir_all(&b).unwrap();
        let f2 = a.join("f2.txt");
        let f = b.join("f.txt");
        std::fs::write(&f2, "v0").unwrap();
        std::fs::hard_link(&f2, &f).unwrap();

        let mut watch = FileWatch::new(
            &[
                root.display().to_string(),
                a.display().to_string(),
                b.display().to_string(),
            ],
            StateGuard::default(),
        )
        .unwrap();

        // Rewriting /a/b/f updates size and mtime of hard-linked /a/f2 -> must Resync so /a refreshes.
        std::fs::write(&f, "v1-longer-content").unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("hard-linked file rewrite")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Resync,
            "rewriting a hard-linked file must resync so sibling columns refresh"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_resyncs_when_hard_linked_file_is_chmodded() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let a = root.join("a");
        let b = a.join("b");
        std::fs::create_dir_all(&b).unwrap();
        let f2 = a.join("f2.txt");
        let f = b.join("f.txt");
        std::fs::write(&f2, "v0").unwrap();
        std::fs::hard_link(&f2, &f).unwrap();

        let mut watch = FileWatch::new(
            &[
                root.display().to_string(),
                a.display().to_string(),
                b.display().to_string(),
            ],
            StateGuard::default(),
        )
        .unwrap();

        // Changing permissions on /a/b/f changes mode of hard-linked /a/f2 -> must Resync so /a refreshes.
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        let batch = tokio::time::timeout(Duration::from_millis(300), watch.changed())
            .await
            .expect("hard-linked file chmod")
            .unwrap();
        assert_eq!(
            batch,
            FileWatchBatch::Resync,
            "chmod on a hard-linked file must resync so sibling columns refresh"
        );

        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn duplicate_watched_inode_and_missing_modify_path_force_resync() {
        // Distinct inodes: no aliasing.
        let mut watched = BTreeMap::new();
        watched.insert(PathBuf::from("/a"), (1, 100));
        watched.insert(PathBuf::from("/a/b"), (1, 101));
        assert!(!has_duplicate_watched_inode(&watched, &BTreeSet::new()));

        // Symlinked path sharing an inode is already covered by Rule (a), not counted as a bind mount.
        watched.insert(PathBuf::from("/link/sub"), (1, 101));
        let links: BTreeSet<PathBuf> = [PathBuf::from("/link")].into_iter().collect();
        assert!(!has_duplicate_watched_inode(&watched, &links));

        // Two distinct non-symlink watched directories sharing (dev, ino) -> bind mount detected.
        watched.insert(PathBuf::from("/mnt/bind_b"), (1, 101));
        assert!(has_duplicate_watched_inode(&watched, &links));

        // When has_aliased_watched_dir is true, any non-ignored event forces Resync.
        let dir_a = PathBuf::from("/a");
        let mut index = WatchIndex {
            has_aliased_watched_dir: true,
            ..WatchIndex::default()
        };
        index.entries.push(ResolvedEntry {
            raw: "/a".into(),
            abs: dir_a.clone(),
            target: Some(dir_a.clone()),
            is_dir: true,
            via_link: false,
            contains_symlink: false,
            contains_aliased_mount: false,
            scanned_epoch: 0,
            dirty_epoch: 0,
        });
        index.by_interest.insert(dir_a.clone(), vec![0]);
        index.dir_by_path.insert(dir_a.clone(), vec![0]);
        index.dir_interests.insert(dir_a.clone());
        let edit = notify::Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(dir_a.join("f.txt"));
        assert!(matches!(
            classify_event(&Ok(edit), &mut index),
            EventEffect::Resync
        ));

        // Missing path on Modify(Data)/Modify(Metadata) resyncs, while missing path on Remove/Modify(Name) does not.
        let gone = PathBuf::from("/nonexistent/hardlink-gone-probe");
        let mod_data = notify::Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(gone.clone());
        assert!(event_hits_hard_linked_file(&mod_data));
        let mod_meta = notify::Event::new(EventKind::Modify(ModifyKind::Metadata(
            notify::event::MetadataKind::Any,
        )))
        .add_path(gone.clone());
        assert!(event_hits_hard_linked_file(&mod_meta));
        let remove = notify::Event::new(EventKind::Remove(notify::event::RemoveKind::File))
            .add_path(gone.clone());
        assert!(!event_hits_hard_linked_file(&remove));
        let rename_from = notify::Event::new(EventKind::Modify(ModifyKind::Name(
            notify::event::RenameMode::From,
        )))
        .add_path(gone);
        assert!(!event_hits_hard_linked_file(&rename_from));
    }

    #[test]
    fn parse_aliased_mount_parents_handles_binds_ordinary_mounts_btrfs_and_escapes() {
        // 1. Bind of a folder (/a/m), bind of a file (/fdir/f2), ordinary single mounts (/boot, /proc, /home),
        //    and a mount point name containing escaped space (\040) and backslash (\134).
        let standard_table = "\
29 1 8:1 / / rw,relatime shared:1 - ext4 /dev/vda1 rw\n\
30 29 8:2 / /boot rw,relatime shared:2 - ext4 /dev/vda2 rw\n\
31 29 0:24 / /proc rw,nosuid,nodev,noexec shared:3 - proc proc rw\n\
32 29 8:3 / /home rw,relatime shared:4 - ext4 /dev/vda3 rw\n\
33 29 8:1 /a/b/c /a/m rw,relatime shared:1 - ext4 /dev/vda1 rw\n\
34 29 8:1 /a/b/f /fdir/f2 rw,relatime shared:1 - ext4 /dev/vda1 rw\n\
35 29 8:1 /a/b/c /sp/my\\040mount\\134dir rw,relatime shared:1 - ext4 /dev/vda1 rw\n";
        let parents = parse_aliased_mount_parents(standard_table);
        let expected: BTreeSet<PathBuf> = [
            PathBuf::from("/a"),
            PathBuf::from("/fdir"),
            PathBuf::from("/sp"),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            parents, expected,
            "ordinary single mounts must not mark /, while folder/file binds and escaped names mark their parent"
        );
        assert_eq!(
            unescape_mountinfo_path("/sp/my\\040mount\\134dir"),
            PathBuf::from("/sp/my mount\\dir")
        );

        // 2. Btrfs with two subvolumes sharing the same major:minor (0:35) marks both parents (/ and /data).
        let btrfs_table = "\
29 1 8:1 / / rw,relatime - ext4 /dev/vda1 rw\n\
40 29 0:35 /@data /data rw,relatime - btrfs /dev/vdb rw,subvol=/@data\n\
41 40 0:35 /@home /data/home rw,relatime - btrfs /dev/vdb rw,subvol=/@home\n";
        let btrfs_parents = parse_aliased_mount_parents(btrfs_table);
        let expected_btrfs: BTreeSet<PathBuf> = [PathBuf::from("/"), PathBuf::from("/data")]
            .into_iter()
            .collect();
        assert_eq!(
            btrfs_parents, expected_btrfs,
            "btrfs subvolumes sharing major:minor mark their parent folders"
        );

        // 3. `contains_aliased_mount` is separate from `contains_symlink`: symlink scan clearing
        //    `contains_symlink = false` never clears `contains_aliased_mount`, and `classify_event`
        //    still includes the folder on events elsewhere.
        let dir_a = PathBuf::from("/nonexistent/mount-a");
        let dir_b = PathBuf::from("/nonexistent/mount-b");
        let mut index = WatchIndex::default();
        index.entries.push(ResolvedEntry {
            raw: dir_a.display().to_string(),
            abs: dir_a.clone(),
            target: Some(dir_a.clone()),
            is_dir: true,
            via_link: false,
            contains_symlink: false,
            contains_aliased_mount: true,
            scanned_epoch: 1,
            dirty_epoch: 2,
        });
        index.entries.push(ResolvedEntry {
            raw: dir_b.display().to_string(),
            abs: dir_b.clone(),
            target: Some(dir_b.clone()),
            is_dir: true,
            via_link: false,
            contains_symlink: false,
            contains_aliased_mount: false,
            scanned_epoch: 1,
            dirty_epoch: 1,
        });
        index.by_interest.insert(dir_a.clone(), vec![0]);
        index.by_interest.insert(dir_b.clone(), vec![1]);
        index.dir_by_path.insert(dir_a.clone(), vec![0]);
        index.dir_by_path.insert(dir_b.clone(), vec![1]);
        index.dir_interests.insert(dir_a.clone());
        index.dir_interests.insert(dir_b.clone());

        commit_symlink_scans(&mut index.entries, &[(0, Some(dir_a.clone()), 2, false)]);
        assert!(
            !index.entries[0].contains_symlink && !index.entries[0].symlink_dirty(),
            "symlink scan cleared dirty and symlink flag"
        );
        assert!(
            index.entries[0].contains_aliased_mount,
            "symlink scan must not clear contains_aliased_mount"
        );

        let edit_b = notify::Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(dir_b.join("f.txt"));
        match classify_event(&Ok(edit_b), &mut index) {
            EventEffect::Paths(paths) => {
                let got: BTreeSet<String> = paths.into_iter().collect();
                let expected: BTreeSet<String> =
                    [dir_a.display().to_string(), dir_b.display().to_string()]
                        .into_iter()
                        .collect();
                assert_eq!(got, expected, "folder with aliased mount included on event");
            }
            other => panic!("expected Paths, got {other:?}"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires Linux user+mount namespace (unshare -Urm) for real mount --bind; run with --ignored"]
    fn native_watch_resyncs_and_tracks_real_bind_mount_before_and_after_watch_setup() {
        const CHILD_ENV: &str = "CHARIOX_WATCH_BIND_MOUNT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let exe = std::env::current_exe().expect("current test executable");
            let output = std::process::Command::new("unshare")
                .args([
                    "-Urm",
                    "--",
                    exe.to_str().expect("utf8 exe path"),
                    "--exact",
                    "machine_files::watch::tests::native_watch_resyncs_and_tracks_real_bind_mount_before_and_after_watch_setup",
                    "--ignored",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .output()
                .expect("spawn unshare -Urm");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed; 0 failed"),
                "real bind-mount test requires unshare -Urm and does not pass when disallowed (status={:?}, stdout={stdout}, stderr={stderr})",
                output.status.code()
            );
            return;
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(async {
            let root =
                std::env::temp_dir().join(format!("files-watch-bind-{}", rand::random::<u64>()));
            let a = root.join("a");
            let b = a.join("b");
            let c = b.join("c");
            let m = a.join("m");
            let f = b.join("f.txt");
            let f2 = a.join("f2.txt");
            for d in [&c, &m] {
                std::fs::create_dir_all(d).unwrap();
            }
            std::fs::write(&f, "v0").unwrap();
            std::fs::write(&f2, "").unwrap();

            let mount_bind = |src: &Path, dst: &Path| {
                let st = std::process::Command::new("mount")
                    .arg("--bind")
                    .arg(src)
                    .arg(dst)
                    .status()
                    .expect("mount --bind");
                assert!(
                    st.success(),
                    "mount --bind {} {} failed ({st:?})",
                    src.display(),
                    dst.display()
                );
            };
            let umount = |dst: &Path| {
                let st = std::process::Command::new("umount")
                    .arg(dst)
                    .status()
                    .expect("umount");
                assert!(st.success(), "umount {} failed ({st:?})", dst.display());
            };

            let (root_s, a_s, b_s, c_s) = (
                root.display().to_string(),
                a.display().to_string(),
                b.display().to_string(),
                c.display().to_string(),
            );

            // Part 1: folder bind (/a/m -> /a/b/c) and file bind (/a/f2 -> /a/b/f) exist BEFORE watch setup.
            mount_bind(&c, &m);
            mount_bind(&f, &f2);
            let mut watch = FileWatch::new(
                &[root_s.clone(), a_s.clone(), b_s.clone(), c_s.clone()],
                StateGuard::default(),
            )
            .unwrap();

            // Creating a file in /a/b/c updates /a/m's mtime in /a -> /a must be named (and not /root).
            std::fs::write(c.join("in-c-1.txt"), "1").unwrap();
            let batch = tokio::time::timeout(Duration::from_millis(500), watch.changed())
                .await
                .expect("create inside pre-existing bind-mounted folder")
                .unwrap();
            match batch {
                FileWatchBatch::Paths(paths) => {
                    let got: BTreeSet<String> = paths.into_iter().collect();
                    let expected: BTreeSet<String> =
                        [a_s.clone(), b_s.clone(), c_s.clone()].into_iter().collect();
                    assert_eq!(
                        got, expected,
                        "pre-existing bind mount /a/m causes /a to refresh on create in /a/b/c (without /root)"
                    );
                }
                other => panic!("expected Paths batch for pre-existing bind mount, got {other:?}"),
            }

            // Rewriting /a/b/f updates /a/f2's size/mtime in /a -> /a must be named (and not /root or /a/b/c).
            std::fs::write(&f, "v1-longer").unwrap();
            let batch = tokio::time::timeout(Duration::from_millis(500), watch.changed())
                .await
                .expect("rewrite of pre-existing bind-mounted file")
                .unwrap();
            match batch {
                FileWatchBatch::Paths(paths) => {
                    let got: BTreeSet<String> = paths.into_iter().collect();
                    let expected: BTreeSet<String> = [a_s.clone(), b_s.clone()].into_iter().collect();
                    assert_eq!(
                        got, expected,
                        "pre-existing file bind mount /a/f2 causes /a to refresh on rewrite of /a/b/f"
                    );
                }
                other => panic!("expected Paths batch for pre-existing file bind mount, got {other:?}"),
            }
            drop(watch);
            umount(&f2);
            umount(&m);

            // Part 2: watch set up with NO bind mounts yet, then `mount --bind /a/b/c /a/m` created AFTER setup.
            let mut watch = FileWatch::new(
                &[root_s, a_s.clone(), b_s.clone(), c_s.clone()],
                StateGuard::default(),
            )
            .unwrap();

            // Without any bind mount, rewriting /a/b/f notifies only /a/b (not /a).
            std::fs::write(&f, "v2-no-bind").unwrap();
            let batch = tokio::time::timeout(Duration::from_millis(500), watch.changed())
                .await
                .expect("rewrite without bind mount")
                .unwrap();
            assert_eq!(
                batch,
                FileWatchBatch::Paths(vec![b_s.clone()]),
                "without bind mount, rewrite of /a/b/f notifies only /a/b"
            );

            // Now mount /a/m AFTER the watch was created.
            mount_bind(&c, &m);

            // First event after the new mount MUST Resync via poll(POLLPRI|POLLERR) on /proc/self/mountinfo.
            std::fs::write(c.join("in-c-after-mount-1.txt"), "after1").unwrap();
            let batch = tokio::time::timeout(Duration::from_millis(500), watch.changed())
                .await
                .expect("first event after post-setup bind mount")
                .unwrap();
            assert_eq!(
                batch,
                FileWatchBatch::Resync,
                "first event after a new mount must Resync via /proc/self/mountinfo poll"
            );

            // Second event after rearm re-read /proc/self/mountinfo includes /a via contains_aliased_mount (not /root).
            std::fs::write(c.join("in-c-after-mount-2.txt"), "after2").unwrap();
            let batch = tokio::time::timeout(Duration::from_millis(500), watch.changed())
                .await
                .expect("second event after post-setup bind mount")
                .unwrap();
            match batch {
                FileWatchBatch::Paths(paths) => {
                    let got: BTreeSet<String> = paths.into_iter().collect();
                    let expected: BTreeSet<String> = [a_s, b_s, c_s].into_iter().collect();
                    assert_eq!(
                        got, expected,
                        "after rearm re-read mountinfo, /a is included on subsequent events in /a/b/c"
                    );
                }
                other => panic!("expected Paths batch after rearm re-read mountinfo, got {other:?}"),
            }

            drop(watch);
            umount(&m);
            std::fs::remove_dir_all(root).unwrap();
        });
    }

    #[test]
    fn classify_event_preserves_tilde_raw_path_and_forces_resync_on_rescan_or_error() {
        let mut index = WatchIndex::default();
        let abs = PathBuf::from("/home/me/work");
        index.entries.push(ResolvedEntry {
            raw: "~/work".into(),
            abs: abs.clone(),
            target: Some(abs.clone()),
            is_dir: true,
            via_link: false,
            contains_symlink: false,
            contains_aliased_mount: false,
            scanned_epoch: 0,
            dirty_epoch: 0,
        });
        index.by_interest.insert(abs.clone(), vec![0]);
        index.dir_by_path.insert(abs.clone(), vec![0]);
        index.dir_interests.insert(abs.clone());

        let event = notify::Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(abs.join("note.txt"));
        match classify_event(&Ok(event), &mut index) {
            EventEffect::Paths(paths) => assert_eq!(paths, vec!["~/work"]),
            _ => panic!("expected verbatim ~/work path"),
        }

        let rescan = notify::Event::new(EventKind::Create(notify::event::CreateKind::File))
            .add_path(abs.join("note.txt"))
            .set_flag(notify::event::Flag::Rescan);
        assert!(matches!(
            classify_event(&Ok(rescan), &mut index),
            EventEffect::Resync
        ));
        assert!(matches!(
            classify_event(&Err(notify::Error::generic("overflow")), &mut index),
            EventEffect::Resync
        ));
    }

    #[tokio::test]
    async fn native_watch_follows_a_link_repointed_after_registration() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let (a, b, links) = (
            root.join("releases/a"),
            root.join("releases/b"),
            root.join("links"),
        );
        for dir in [&a, &b, &links] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let current = links.join("current");
        std::os::unix::fs::symlink(&a, &current).unwrap();
        let mut watch =
            FileWatch::new(&[current.display().to_string()], StateGuard::default()).unwrap();
        let next = links.join("current.next");
        std::os::unix::fs::symlink(&b, &next).unwrap();
        std::fs::rename(&next, &current).unwrap();
        let repoint = tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("repointing the link invalidates the listing")
            .unwrap();
        assert_eq!(repoint, FileWatchBatch::Resync);
        std::fs::write(b.join("new"), "after").unwrap();
        let after = tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("a change in the new target invalidates the listing")
            .unwrap();
        assert_eq!(
            after,
            FileWatchBatch::Resync,
            "change inside symlinked folder forces full resync"
        );
        std::fs::write(a.join("old"), "ignored").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), watch.changed())
                .await
                .is_err(),
            "the previous target is no longer watched"
        );
        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_follows_a_link_above_the_file_repointed_after_registration() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let (a, b, links) = (
            root.join("releases/a"),
            root.join("releases/b"),
            root.join("links"),
        );
        for dir in [&a, &b, &links] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("note"), "before").unwrap();
        }
        let current = links.join("current");
        std::os::unix::fs::symlink(&a, &current).unwrap();
        let mut watch = FileWatch::new(
            &[current.join("note").display().to_string()],
            StateGuard::default(),
        )
        .unwrap();
        let next = links.join("current.next");
        std::os::unix::fs::symlink(&b, &next).unwrap();
        std::fs::rename(&next, &current).unwrap();
        let repoint = tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("repointing the link above the file invalidates it")
            .unwrap();
        assert_eq!(repoint, FileWatchBatch::Resync);
        std::fs::write(b.join("note"), "after").unwrap();
        tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("an edit of the file in the new target invalidates it")
            .unwrap();
        std::fs::write(a.join("note"), "ignored").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), watch.changed())
                .await
                .is_err(),
            "the previous target is no longer watched"
        );
        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_follows_a_chain_of_links_repointed_at_the_middle() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let (a, b, entry, aliases) = (
            root.join("releases/a"),
            root.join("releases/b"),
            root.join("entry"),
            root.join("aliases"),
        );
        for dir in [&a, &b, &entry, &aliases] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("note"), "before").unwrap();
        }
        let (selected, current) = (aliases.join("selected"), entry.join("current"));
        std::os::unix::fs::symlink(&a, &selected).unwrap();
        std::os::unix::fs::symlink(&selected, &current).unwrap();
        let mut watch = FileWatch::new(
            &[current.join("note").display().to_string()],
            StateGuard::default(),
        )
        .unwrap();
        let next = aliases.join("selected.next");
        std::os::unix::fs::symlink(&b, &next).unwrap();
        std::fs::rename(&next, &selected).unwrap();
        let repoint = tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("repointing the middle link invalidates the file")
            .unwrap();
        assert_eq!(repoint, FileWatchBatch::Resync);
        std::fs::write(b.join("note"), "after").unwrap();
        tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("an edit of the file in the new target invalidates it")
            .unwrap();
        std::fs::write(a.join("note"), "ignored").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), watch.changed())
                .await
                .is_err(),
            "the previous target is no longer watched"
        );
        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn native_watch_follows_an_ancestor_directory_renamed_and_recreated() {
        let root = std::env::temp_dir().join(format!("files-watch-{}", rand::random::<u64>()));
        let (app, old) = (root.join("projects/app"), root.join("projects/app.old"));
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(app.join("src/note"), "before").unwrap();
        let mut watch = FileWatch::new(
            &[app.join("src/note").display().to_string()],
            StateGuard::default(),
        )
        .unwrap();
        std::fs::rename(&app, &old).unwrap();
        let renamed = tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("renaming an ancestor invalidates the file")
            .unwrap();
        assert_eq!(renamed, FileWatchBatch::Resync);
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(app.join("src/note"), "recreated").unwrap();
        let recreated = tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("recreating the tree invalidates the file")
            .unwrap();
        assert_eq!(recreated, FileWatchBatch::Resync);
        while tokio::time::timeout(Duration::from_millis(60), watch.changed())
            .await
            .is_ok()
        {}
        std::fs::write(app.join("src/note"), "after").unwrap();
        tokio::time::timeout(Duration::from_millis(500), watch.changed())
            .await
            .expect("an edit of the recreated file invalidates it")
            .unwrap();
        while tokio::time::timeout(Duration::from_millis(60), watch.changed())
            .await
            .is_ok()
        {}
        std::fs::write(old.join("src/note"), "ignored").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), watch.changed())
                .await
                .is_err(),
            "the moved tree is no longer watched"
        );
        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_watch_refuses_unbounded_and_protected_interests() {
        assert!(FileWatch::new(&vec!["/".into(); 65], StateGuard::default()).is_err());
        assert!(FileWatch::new(&[], StateGuard::default()).is_err());
        let guard = StateGuard::new(Some("/var/tmp/files-watch-vault"));
        assert!(
            FileWatch::new(&["/var/tmp/files-watch-vault".into()], guard)
                .err()
                .unwrap()
                .contains("state or Vault")
        );
    }
}
