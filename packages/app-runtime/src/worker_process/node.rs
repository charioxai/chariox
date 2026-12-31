//! Verified Node.js LTS worker preparation. The worker enters OS containment
//! (Linux Landlock + seccomp + cgroup v2; macOS Seatbelt + RSS watchdog)
//! before executing any guest JavaScript.
use super::{
    node_config::{NodeLaunch, NodeMigration, NodeRuntimeIdentity},
    record::PreparedLaunch,
    wasm::{compile, domain::OwnedProcess, input_file, snapshot, storage, trusted_runtime},
    PreparedWorker, ResourceDomain, WorkerError, WORKER_MEMORY_LIMIT_BYTES,
};
use crate::{
    installation::StageTrustBinding,
    private_fs::Dir,
    release_store::{aot_cache::AotError, VerifiedReleaseLease},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    ffi::{CString, OsStr},
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const MIN_SUPPORTED_NODE_MAJOR: u32 = 22;
const PROBE_CACHE_LIMIT: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FileStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

impl FileStamp {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProbeCacheKey {
    worker_stamp: FileStamp,
    node_path: PathBuf,
    node_stamp: FileStamp,
}

#[derive(Debug, Clone)]
enum ProbeCacheEntry {
    Verified(NodeRuntimeIdentity),
    Incompatible,
}

fn probe_cache() -> &'static Mutex<HashMap<ProbeCacheKey, ProbeCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<ProbeCacheKey, ProbeCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_probe_cache(key: ProbeCacheKey, entry: ProbeCacheEntry) {
    let mut cache = probe_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.len() >= PROBE_CACHE_LIMIT && !cache.contains_key(&key) {
        cache.clear();
    }
    cache.insert(key, entry);
}

fn parse_supported_node_major(version: &str) -> Option<u32> {
    let stripped = version.trim().strip_prefix('v')?;
    let major = stripped.split('.').next()?.parse::<u32>().ok()?;
    (major >= MIN_SUPPORTED_NODE_MAJOR).then_some(major)
}

#[cfg(target_os = "linux")]
fn parse_is_private_user_group(uid: u32, gid: u32, passwd: &str, group: &str) -> bool {
    let mut username: Option<&str> = None;
    for line in passwd.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = trimmed.split(':');
        let Some(name) = fields.next().filter(|value| !value.is_empty()) else {
            continue;
        };
        let _pw = fields.next();
        let Some(pw_uid) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let Some(pw_gid) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        if pw_uid == uid {
            if pw_gid != gid {
                return false;
            }
            username = Some(name);
        } else if pw_gid == gid {
            // Another account shares this primary GID (e.g. `users` or `staff`).
            return false;
        }
    }
    let Some(username) = username else {
        return false;
    };

    let mut matched_group = false;
    for line in group.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = trimmed.split(':');
        let Some(gr_name) = fields.next() else {
            continue;
        };
        let _pw = fields.next();
        let Some(gr_gid) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        if gr_gid != gid {
            continue;
        }
        if gr_name != username {
            // Shared group name (e.g. `docker`, `users`, `staff`) is never a UPG.
            return false;
        }
        let members = fields.next().unwrap_or("");
        if members
            .split(',')
            .map(str::trim)
            .filter(|member| !member.is_empty())
            .any(|member| member != username)
        {
            return false;
        }
        matched_group = true;
    }
    matched_group
}

#[cfg(target_os = "linux")]
fn is_private_linux_user_group(uid: u32, gid: u32) -> bool {
    let Ok(passwd) = std::fs::read_to_string("/etc/passwd") else {
        return false;
    };
    let Ok(group) = std::fs::read_to_string("/etc/group") else {
        return false;
    };
    parse_is_private_user_group(uid, gid, &passwd, &group)
}

#[cfg(not(target_os = "linux"))]
fn is_private_linux_user_group(_uid: u32, _gid: u32) -> bool {
    // macOS primary group is `staff` (gid 20), which is shared across all local users.
    false
}

fn trusted_group_write(
    uid: u32,
    gid: u32,
    euid: u32,
    egid: u32,
    egid_is_private_user_group: bool,
) -> bool {
    if gid == 0 {
        return true;
    }
    #[cfg(target_os = "macos")]
    if gid == 80 {
        // macOS `admin` group owns standard Homebrew prefixes (`/opt/homebrew`, `/usr/local`) with 0775.
        return true;
    }
    #[cfg(target_os = "linux")]
    if uid == euid && gid == egid && egid_is_private_user_group {
        // User-owned paths writable only by a verified single-user Linux UPG (umask 0002).
        return true;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (uid, euid, egid, egid_is_private_user_group);
    false
}

fn trusted_owner_and_dir_mode(
    uid: u32,
    gid: u32,
    mode: u32,
    euid: u32,
    egid: u32,
    egid_is_private_user_group: bool,
    allow_root_sticky: bool,
) -> bool {
    let trusted_owner = uid == 0 || uid == euid;
    if !trusted_owner {
        return false;
    }
    let world_writable = mode & 0o002 != 0;
    let group_writable = mode & 0o020 != 0;
    if !world_writable
        && (!group_writable
            || trusted_group_write(uid, gid, euid, egid, egid_is_private_user_group))
    {
        return true;
    }
    allow_root_sticky && uid == 0 && (mode & 0o1000 != 0)
}

fn verify_trusted_directory_chain(
    dir: &Path,
    euid: u32,
    egid: u32,
    egid_is_private_user_group: bool,
) -> bool {
    if !dir.is_absolute() {
        return false;
    }
    for (depth, ancestor) in dir.ancestors().enumerate() {
        let Ok(meta) = std::fs::metadata(ancestor) else {
            return false;
        };
        if !meta.is_dir() {
            return false;
        }
        // Immediate parent directory must never be world-writable (even sticky);
        // higher root-owned sticky directories (e.g. /tmp) prevent other users from
        // replacing owner-private subdirectories beneath them.
        let allow_root_sticky = depth > 0;
        if !trusted_owner_and_dir_mode(
            meta.uid(),
            meta.gid(),
            meta.mode(),
            euid,
            egid,
            egid_is_private_user_group,
            allow_root_sticky,
        ) {
            return false;
        }
    }
    true
}

/// Why this machine runs no Node App, told apart by what repairs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeUnavailable {
    /// `chariox-app-node-worker`, which comes with Chariox, is missing or refused.
    Worker,
    /// `CHARIOX_NODE_BIN` names a Node.js that is missing or refused; no other is tried.
    Configured,
    /// No Node.js that the App runtime accepts.
    NotFound,
}

fn open_worker(program: &Path) -> Result<File, AotError> {
    let directory = Dir::open_installed_parent(program.parent().ok_or(AotError::Runtime)?)
        .map_err(|_| AotError::Runtime)?;
    let installed = directory
        .open_installed(program.file_name().ok_or(AotError::Runtime)?)
        .map_err(|_| AotError::Runtime)?;
    let metadata = installed.metadata()?;
    if !metadata.is_file()
        || !trusted_runtime(metadata.uid(), metadata.mode(), unsafe { libc::geteuid() })
    {
        return Err(AotError::Runtime);
    }
    Ok(installed)
}

/// Verifies that `path` is an absolute path to a trusted executable regular file
/// whose symlink parent and canonical ancestor chain are not writable by untrusted users,
/// before any process is ever spawned for identity probing.
fn verify_trusted_node_binary(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let euid = unsafe { libc::geteuid() };
    let egid = unsafe { libc::getegid() };
    let egid_is_private_user_group = is_private_linux_user_group(euid, egid);
    let link_parent = path.parent()?;
    if !verify_trusted_directory_chain(link_parent, euid, egid, egid_is_private_user_group) {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    let canonical_parent = canonical.parent()?;
    if !verify_trusted_directory_chain(canonical_parent, euid, egid, egid_is_private_user_group) {
        return None;
    }
    let meta = std::fs::metadata(&canonical).ok()?;
    let trusted_file = meta.is_file()
        && (meta.mode() & 0o111 != 0)
        && (meta.uid() == 0 || meta.uid() == euid)
        && (meta.mode() & 0o002 == 0)
        && (meta.mode() & 0o020 == 0
            || trusted_group_write(
                meta.uid(),
                meta.gid(),
                euid,
                egid,
                egid_is_private_user_group,
            ));
    trusted_file.then_some(canonical)
}

fn collect_trusted_node_candidates(parent: &Path, path_env: Option<&OsStr>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut push_candidate = |path: PathBuf| {
        if let Some(canonical) = verify_trusted_node_binary(&path) {
            if seen.insert(canonical.clone()) {
                candidates.push(canonical);
            }
        }
    };
    push_candidate(parent.join("node"));
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            if !dir.is_absolute() {
                continue;
            }
            push_candidate(dir.join("node"));
        }
    }
    candidates
}

fn kernel_node_search_path() -> Option<std::ffi::OsString> {
    let mut search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    for fallback in ["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"] {
        let dir = PathBuf::from(fallback);
        if !search_dirs.contains(&dir) {
            search_dirs.push(dir);
        }
    }
    std::env::join_paths(&search_dirs).ok()
}

/// Verified Node.js executable candidates produced by `NodeRuntime::trusted_node_candidates_for_kernel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeCandidateSource {
    /// Caller explicitly configured `CHARIOX_NODE_BIN`; do not silently fall back on timeout or failure.
    Explicit(PathBuf),
    /// Automatically discovered trusted candidates in precedence order (`<kernel_dir>/node`, trusted `PATH`, standard paths).
    Discovered(Vec<PathBuf>),
}

pub struct NodeRuntime {
    executable: File,
    #[cfg(target_os = "macos")]
    copy: super::wasm::pinned::PrivateCopy,
    node_binary: PathBuf,
    identity: NodeRuntimeIdentity,
}

fn is_unusable_node_probe(stderr: &str) -> bool {
    stderr.contains("APP_NODE_PROBE_UNUSABLE:")
}

impl NodeRuntime {
    /// Open and verify an installed `chariox-app-node-worker` binary together
    /// with a pinned Node.js LTS executable.
    pub fn open(program: &Path, node_binary: &Path) -> Result<Self, AotError> {
        let mut installed = open_worker(program)?;
        let canonical_node = verify_trusted_node_binary(node_binary).ok_or(AotError::Runtime)?;
        let worker_stamp = FileStamp::from_metadata(&installed.metadata()?);
        let node_stamp = FileStamp::from_metadata(&std::fs::metadata(&canonical_node)?);
        let cache_key = ProbeCacheKey {
            worker_stamp,
            node_path: canonical_node.clone(),
            node_stamp,
        };
        if let Some(cached) = probe_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&cache_key)
            .cloned()
        {
            return match cached {
                ProbeCacheEntry::Verified(identity) => {
                    #[cfg(target_os = "macos")]
                    let (executable, copy, _) = super::wasm::pinned::PrivateCopy::create(
                        &mut installed,
                        &std::env::temp_dir(),
                    )?;
                    #[cfg(target_os = "linux")]
                    let executable = installed;
                    Ok(Self {
                        executable,
                        #[cfg(target_os = "macos")]
                        copy,
                        node_binary: canonical_node,
                        identity,
                    })
                }
                ProbeCacheEntry::Incompatible => Err(AotError::Incompatible),
            };
        }

        let expected_node_sha = sha256_file(&canonical_node)?;

        #[cfg(target_os = "linux")]
        let (executable, build) = {
            let mut hash = Sha256::new();
            let mut buffer = [0; 64 * 1024];
            loop {
                let size = installed.read(&mut buffer)?;
                if size == 0 {
                    break;
                }
                hash.update(&buffer[..size]);
            }
            (installed, format!("sha256:{:x}", hash.finalize()))
        };
        #[cfg(target_os = "macos")]
        let (executable, copy, build) =
            super::wasm::pinned::PrivateCopy::create(&mut installed, &std::env::temp_dir())?;
        #[cfg(target_os = "linux")]
        let verified = executable_path(std::os::fd::AsRawFd::as_raw_fd(&executable));
        #[cfg(target_os = "macos")]
        let verified = copy.path(&executable)?;

        let node_arg = canonical_node.to_str().ok_or(AotError::Runtime)?;
        let output =
            match compile::run(&verified, &["identity", "--node", node_arg], &[], 16 * 1024) {
                Ok(output) => output,
                Err(AotError::Compile(stderr)) if is_unusable_node_probe(&stderr) => {
                    record_probe_cache(cache_key, ProbeCacheEntry::Incompatible);
                    return Err(AotError::Incompatible);
                }
                Err(err) => return Err(err),
            };
        let identity: NodeRuntimeIdentity =
            serde_json::from_slice(&output).map_err(|_| AotError::Incompatible)?;
        if identity.worker_build != build || identity.node_sha256 != expected_node_sha {
            return Err(AotError::Integrity);
        }
        if parse_supported_node_major(&identity.node_version).is_none() {
            record_probe_cache(cache_key, ProbeCacheEntry::Incompatible);
            return Err(AotError::Incompatible);
        }
        record_probe_cache(cache_key, ProbeCacheEntry::Verified(identity.clone()));
        Ok(Self {
            executable,
            #[cfg(target_os = "macos")]
            copy,
            node_binary: canonical_node,
            identity,
        })
    }

    /// Open `chariox-app-node-worker` inside `parent`, resolving Node.js LTS
    /// in strict precedence:
    /// 1. Explicit `explicit_node` (`CHARIOX_NODE_BIN`), if non-empty (fails closed if invalid).
    /// 2. Sibling `<parent>/node`, if present and supported.
    /// 3. First supported (`>= v22`) executable `node` on `path_env`.
    pub fn open_beside_dir(
        parent: &Path,
        explicit_node: Option<&OsStr>,
        path_env: Option<&OsStr>,
    ) -> Result<Self, AotError> {
        let worker = parent.join("chariox-app-node-worker");
        if let Some(explicit) = explicit_node.filter(|value| !value.is_empty()) {
            return Self::open(&worker, Path::new(explicit));
        }

        let candidates = collect_trusted_node_candidates(parent, path_env);

        let mut last_error = AotError::Runtime;
        let mut sandbox_error = None;
        let mut transient_error = None;
        for candidate in candidates {
            match Self::open(&worker, &candidate) {
                Ok(runtime) => return Ok(runtime),
                Err(error) => {
                    if Self::is_sandbox_error(&error) && sandbox_error.is_none() {
                        sandbox_error = Some(error);
                    } else if matches!(error, AotError::Compile(_)) && transient_error.is_none() {
                        transient_error = Some(error);
                    } else {
                        last_error = error;
                    }
                }
            }
        }
        Err(sandbox_error.or(transient_error).unwrap_or(last_error))
    }

    /// Returns whether a `node --version` output string satisfies the minimum supported major version (`>= 22`).
    pub fn is_supported_node_version(version_output: &str) -> bool {
        parse_supported_node_major(version_output).is_some()
    }

    /// Return verified, canonical Node.js executable candidates for the kernel process in the
    /// exact same precedence as `NodeRuntime::beside_kernel` (`CHARIOX_NODE_BIN` -> sibling
    /// `<kernel_dir>/node` -> trusted absolute `PATH` + standard system paths), preserving
    /// whether the candidate came from an explicit override or automatic discovery.
    ///
    /// Every returned path has already passed owner/mode/directory-chain verification before
    /// any process is spawned; callers can probe `--version` under their own cancellation and
    /// deadline budget and validate with `NodeRuntime::is_supported_node_version`.
    pub fn trusted_node_candidates_for_kernel() -> Result<NodeCandidateSource, AotError> {
        let kernel = std::env::current_exe()?;
        let parent = kernel.parent().ok_or(AotError::Incompatible)?;
        let explicit = std::env::var_os("CHARIOX_NODE_BIN");
        if let Some(explicit) = explicit.as_deref().filter(|value| !value.is_empty()) {
            let canonical =
                verify_trusted_node_binary(Path::new(explicit)).ok_or(AotError::Runtime)?;
            return Ok(NodeCandidateSource::Explicit(canonical));
        }
        let joined = kernel_node_search_path();
        Ok(NodeCandidateSource::Discovered(
            collect_trusted_node_candidates(parent, joined.as_deref()),
        ))
    }

    /// Open `chariox-app-node-worker` beside the kernel executable, using
    /// `CHARIOX_NODE_BIN`, a sibling `node`, `PATH`, or standard system paths.
    pub fn beside_kernel() -> Result<Self, AotError> {
        let kernel = std::env::current_exe()?;
        let parent = kernel.parent().ok_or(AotError::Incompatible)?;
        let explicit = std::env::var_os("CHARIOX_NODE_BIN");
        if explicit.as_deref().is_some_and(|value| !value.is_empty()) {
            return Self::open_beside_dir(parent, explicit.as_deref(), None);
        }
        let joined = kernel_node_search_path();
        Self::open_beside_dir(parent, None, joined.as_deref())
    }

    /// Returns whether an `AotError` reflects an OS containment failure rather than a missing
    /// or unusable Node.js executable.
    pub fn is_sandbox_error(error: &AotError) -> bool {
        matches!(error, AotError::Compile(stderr) if stderr.contains("APP_SANDBOX_"))
    }

    /// What to repair on this machine for an already-computed `AotError`, returning `None`
    /// when OS containment itself or a transient probe failure occurred rather than missing
    /// or unusable Node.js.
    pub fn unavailable_for_error(
        error: &AotError,
        worker: &Path,
        configured: bool,
    ) -> Option<NodeUnavailable> {
        if !matches!(error, AotError::Incompatible | AotError::Runtime) {
            return None;
        }
        Some(Self::unavailable(worker, configured))
    }

    /// What to repair on this machine, or `None` when `beside_kernel` opens or when the failure
    /// came from OS containment or a transient probe error rather than Node.js availability.
    pub fn unavailable_beside_kernel() -> Option<NodeUnavailable> {
        let error = Self::beside_kernel().err()?;
        if !matches!(error, AotError::Incompatible | AotError::Runtime) {
            return None;
        }
        let worker = std::env::current_exe()
            .ok()
            .and_then(|kernel| Some(kernel.parent()?.join("chariox-app-node-worker")));
        let configured = std::env::var_os("CHARIOX_NODE_BIN").is_some_and(|node| !node.is_empty());
        Some(worker.map_or(NodeUnavailable::Worker, |worker| {
            Self::unavailable(&worker, configured)
        }))
    }

    /// Map a `NodeRuntime::open` / `NodeRuntime::beside_kernel` failure to the user-facing App
    /// lifecycle error code so wrapper-only `PATH`, configured wrapper, missing worker, and
    /// unavailable OS containment each surface their exact plain message.
    pub fn open_error_code(
        error: &AotError,
        worker: Option<&Path>,
        configured: bool,
    ) -> &'static str {
        if Self::is_sandbox_error(error) {
            return "app_wasm_containment";
        }
        if matches!(error, AotError::Incompatible | AotError::Runtime) {
            return match worker.map_or(NodeUnavailable::Worker, |worker| {
                Self::unavailable(worker, configured)
            }) {
                NodeUnavailable::Worker => "app_wasm_runtime",
                NodeUnavailable::Configured => "app_install_node_configured_unusable",
                NodeUnavailable::NotFound => "app_install_node_runtime_unavailable",
            };
        }
        super::wasm::aot_error_code(error)
    }

    pub fn open_error_code_beside_kernel(error: &AotError) -> &'static str {
        let worker = std::env::current_exe()
            .ok()
            .and_then(|kernel| Some(kernel.parent()?.join("chariox-app-node-worker")));
        let configured = std::env::var_os("CHARIOX_NODE_BIN").is_some_and(|node| !node.is_empty());
        Self::open_error_code(error, worker.as_deref(), configured)
    }

    /// Why a refused runtime is refused; `configured`: one Node.js was named and nothing else tried.
    pub fn unavailable(worker: &Path, configured: bool) -> NodeUnavailable {
        if open_worker(worker).is_err() {
            NodeUnavailable::Worker
        } else if configured {
            NodeUnavailable::Configured
        } else {
            NodeUnavailable::NotFound
        }
    }

    pub fn identity(&self) -> &NodeRuntimeIdentity {
        &self.identity
    }

    pub fn node_binary(&self) -> &Path {
        &self.node_binary
    }

    fn program(&self, descriptor: i32) -> Result<PathBuf, AotError> {
        #[cfg(target_os = "linux")]
        {
            Ok(executable_path(descriptor))
        }
        #[cfg(target_os = "macos")]
        {
            let _ = descriptor;
            self.copy.path(&self.executable)
        }
    }
}

struct NodeDomain {
    descriptors: [File; 2],
    data: Dir,
    _runtime: NodeRuntime,
    _release: VerifiedReleaseLease,
    process: OwnedProcess,
}

impl ResourceDomain for NodeDomain {
    fn private_data_directory(&self) -> Result<File, WorkerError> {
        self.data.0.try_clone().map_err(|_| WorkerError::Io)
    }
    fn setup_descriptors(&self) -> &[File] {
        &self.descriptors
    }
    fn verify_before_continue(&mut self, pid: libc::pid_t) -> Result<(), WorkerError> {
        self.process.verify(pid)
    }
    fn needs_periodic_check(&self) -> bool {
        false
    }
    fn terminate(&mut self, pid: libc::pid_t) {
        self.process.terminate(pid);
    }
    fn reap_domain_blocking(&mut self) {}
}

impl PreparedWorker {
    /// Prepare a contained Node.js LTS worker from an installation-derived
    /// manifest/identity and a verified release lease.
    pub fn prepare_node(
        runtime: NodeRuntime,
        release: VerifiedReleaseLease,
        binding: &StageTrustBinding,
        database: &Path,
    ) -> Result<Self, WorkerError> {
        Self::prepare_node_update(
            runtime,
            release,
            binding,
            database,
            None,
            Some(binding.token().generation),
            WORKER_MEMORY_LIMIT_BYTES,
        )
    }

    /// Prepare a contained Node.js LTS worker with explicit update/migration
    /// parameters and memory ceiling.
    pub fn prepare_node_update(
        runtime: NodeRuntime,
        release: VerifiedReleaseLease,
        binding: &StageTrustBinding,
        database: &Path,
        migrate_from: Option<u32>,
        committed: Option<u64>,
        memory_limit_bytes: u64,
    ) -> Result<Self, WorkerError> {
        if release.package_digest() != binding.package_digest() {
            return Err(WorkerError::Identity);
        }
        let manifest = release
            .manifest()
            .wasm()
            .ok_or(WorkerError::Preparation)?
            .clone();
        if manifest.runtime.node_entry().is_none() {
            return Err(WorkerError::Preparation);
        }
        let (_entry_path, entry_digest) = release
            .verify_node_entry()
            .map_err(|_| WorkerError::Preparation)?;
        let mut migrations = Vec::new();
        if let Some(start) = migrate_from {
            let mut from = start;
            for step in manifest
                .migrations
                .iter()
                .flat_map(|m| &m.steps)
                .filter(|s| s.from >= start)
            {
                if step.from != from {
                    return Err(WorkerError::Preparation);
                }
                let digest = release
                    .verify_node_migration(&step.entry)
                    .map_err(|_| WorkerError::Preparation)?;
                migrations.push(NodeMigration {
                    from: step.from,
                    to: step.to,
                    entry: step.entry.clone(),
                    digest,
                });
                from = step.to;
            }
            if migrations.is_empty() {
                return Err(WorkerError::Preparation);
            }
        }
        let generation = binding.token().generation.to_string();
        let installation = binding.token().installation_id.clone();
        let release_digest = release.package_digest().to_owned();
        let root_path = storage::root(database)?;
        let root = Dir::open_or_create_private_child(
            root_path.parent().ok_or(WorkerError::Preparation)?,
            root_path.file_name().ok_or(WorkerError::Preparation)?,
        )
        .map_err(|_| WorkerError::Preparation)?;
        let data_name = storage::installation(&installation);
        let installation_root = match root.create_child(OsStr::new(&data_name)) {
            Ok(data) => data,
            Err(crate::private_fs::FsError::Io(error))
                if error.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                root.child(OsStr::new(&data_name))
                    .map_err(|_| WorkerError::Preparation)?
            }
            Err(_) => return Err(WorkerError::Preparation),
        };
        let metadata = installation_root
            .0
            .metadata()
            .map_err(|_| WorkerError::Preparation)?;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o7777 != 0o700 {
            return Err(WorkerError::Preparation);
        }
        let child = |name: &str| match installation_root.create_child(OsStr::new(name)) {
            Ok(dir) => Ok(dir),
            Err(crate::private_fs::FsError::Io(error))
                if error.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                installation_root.child(OsStr::new(name))
            }
            Err(error) => Err(error),
        };
        let data = child("data").map_err(|_| WorkerError::Preparation)?;
        let tmp = child("tmp").map_err(|_| WorkerError::Preparation)?;
        for dir in [&data, &tmp] {
            let metadata = dir.0.metadata().map_err(|_| WorkerError::Preparation)?;
            if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o7777 != 0o700 {
                return Err(WorkerError::Preparation);
            }
            dir.sync().map_err(|_| WorkerError::Preparation)?;
        }
        installation_root
            .sync()
            .map_err(|_| WorkerError::Preparation)?;
        let installation_path = root_path.join(&data_name);
        let release_root = release
            .payload_path()
            .to_str()
            .ok_or(WorkerError::Preparation)?
            .to_owned();
        let node_binary = runtime
            .node_binary
            .to_str()
            .ok_or(WorkerError::Preparation)?
            .to_owned();
        let launch = NodeLaunch {
            generation: generation.clone(),
            installation_id: installation.clone(),
            release_digest: release_digest.clone(),
            manifest,
            release_root,
            entry_digest,
            installation_root: Some(
                installation_path
                    .to_str()
                    .ok_or(WorkerError::Preparation)?
                    .into(),
            ),
            node_binary,
            memory_limit_bytes: memory_limit_bytes
                .clamp(32 * 1024 * 1024, WORKER_MEMORY_LIMIT_BYTES),
            migrations,
        };
        let encoded = serde_json::to_vec(&launch).map_err(|_| WorkerError::Preparation)?;
        if !data.try_lock().map_err(|_| WorkerError::Preparation)? {
            return Err(WorkerError::ResourceDomain);
        }
        data.sync().map_err(|_| WorkerError::Preparation)?;
        root.sync().map_err(|_| WorkerError::Preparation)?;
        let config = input_file(&root, &encoded)?;
        let record = PreparedLaunch::Node {
            generation,
            installation,
            release_digest,
        };
        record.encode()?;
        // Setup descriptors: FD5 = NodeLaunch JSON, FD6 = executable pin.
        let prepared = Self {
            program: CString::new(
                runtime
                    .program(6)
                    .map_err(|_| WorkerError::Preparation)?
                    .as_os_str()
                    .as_encoded_bytes(),
            )
            .map_err(|_| WorkerError::Preparation)?,
            arguments: vec![CString::new("serve-supervised").unwrap()],
            record,
            _objects: vec![],
            domain: Box::new(NodeDomain {
                descriptors: [
                    config,
                    runtime
                        .executable
                        .try_clone()
                        .map_err(|_| WorkerError::Preparation)?,
                ],
                data,
                _runtime: runtime,
                _release: release,
                process: OwnedProcess::new(None),
            }),
        };
        let (prepared, result) = prepared.visit_private_data(|data| {
            snapshot::prepare(&installation_root, data, committed, migrate_from.is_some())
        })?;
        result?;
        Ok(prepared)
    }
}

fn sha256_file(path: &Path) -> Result<String, AotError> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}

#[cfg(target_os = "linux")]
fn executable_path(descriptor: i32) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{descriptor}"))
}

#[cfg(test)]
mod tests {
    use super::{parse_supported_node_major, trusted_owner_and_dir_mode};

    #[test]
    fn supported_node_major_accepts_lts_22_and_24_and_rejects_older() {
        assert_eq!(parse_supported_node_major("v22.22.1\n"), Some(22));
        assert_eq!(parse_supported_node_major("v24.20.0\n"), Some(24));
        assert_eq!(parse_supported_node_major("v20.19.0\n"), None);
        assert_eq!(parse_supported_node_major("v18.20.0\n"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn private_user_group_parser_accepts_upg_and_rejects_shared_groups() {
        use super::parse_is_private_user_group;

        let passwd = "\
root:x:0:0:root:/root:/bin/bash
alice:x:1000:1000::/home/alice:/bin/bash
bob:x:1001:100::/home/bob:/bin/bash
carol:x:1002:100::/home/carol:/bin/bash
runner:x:1003:127::/home/runner:/bin/bash
";
        let group = "\
root:x:0:
users:x:100:
docker:x:127:runner
alice:x:1000:
";
        assert!(parse_is_private_user_group(1000, 1000, passwd, group));
        assert!(parse_is_private_user_group(
            1000,
            1000,
            passwd,
            "alice:x:1000:alice\n"
        ));
        // Shared primary group (`users`) rejected.
        assert!(!parse_is_private_user_group(1001, 100, passwd, group));
        // Shared runner group (`docker`, group name != username) rejected.
        assert!(!parse_is_private_user_group(1003, 127, passwd, group));
        // Another user added to alice's group rejected.
        assert!(!parse_is_private_user_group(
            1000,
            1000,
            passwd,
            "alice:x:1000:bob\n"
        ));
        // Missing group entry fails closed.
        assert!(!parse_is_private_user_group(1000, 1000, passwd, ""));
    }

    #[test]
    fn dir_trust_accepts_trusted_group_write_and_rejects_world_or_foreign_group_write() {
        let euid = 1001;
        let egid = 1001;
        // Standard 0755 root and user dirs.
        assert!(trusted_owner_and_dir_mode(
            0, 0, 0o755, euid, egid, false, false
        ));
        assert!(trusted_owner_and_dir_mode(
            euid, egid, 0o755, euid, egid, false, false
        ));
        // Shared primary group (e.g. macOS staff gid=20, Linux users/docker) MUST reject 0775.
        assert!(!trusted_owner_and_dir_mode(
            euid, 20, 0o775, euid, 20, false, false
        ));
        assert!(!trusted_owner_and_dir_mode(
            euid, egid, 0o775, euid, egid, false, false
        ));
        // Verified Linux UPG accepts 0775; non-Linux never treats egid as a private group.
        #[cfg(target_os = "linux")]
        assert!(trusted_owner_and_dir_mode(
            euid, egid, 0o775, euid, egid, true, false
        ));
        #[cfg(target_os = "macos")]
        assert!(!trusted_owner_and_dir_mode(
            euid, 20, 0o775, euid, 20, true, false
        ));
        // Root-owned wheel/root group 0775.
        assert!(trusted_owner_and_dir_mode(
            0, 0, 0o775, euid, egid, false, false
        ));
        // macOS Homebrew admin group (gid 80) 0775.
        #[cfg(target_os = "macos")]
        assert!(trusted_owner_and_dir_mode(
            euid, 80, 0o775, euid, egid, false, false
        ));
        // Foreign group 0775 must remain rejected for both user and root owners.
        assert!(!trusted_owner_and_dir_mode(
            euid, 9999, 0o775, euid, egid, true, false
        ));
        assert!(!trusted_owner_and_dir_mode(
            0, 9999, 0o775, euid, egid, true, false
        ));
        // Foreign owner must always be rejected even at 0755.
        assert!(!trusted_owner_and_dir_mode(
            2000, egid, 0o755, euid, egid, true, false
        ));
        // World-writable (0777) must ALWAYS be rejected without sticky root higher ancestor.
        assert!(!trusted_owner_and_dir_mode(
            euid, egid, 0o777, euid, egid, true, false
        ));
        assert!(!trusted_owner_and_dir_mode(
            euid, egid, 0o777, euid, egid, true, true
        ));
        assert!(!trusted_owner_and_dir_mode(
            0, 0, 0o777, euid, egid, true, true
        ));
        // Root sticky (/tmp 1777) allowed only as higher ancestor (depth > 0), never immediate parent.
        assert!(!trusted_owner_and_dir_mode(
            0, 0, 0o1777, euid, egid, true, false
        ));
        assert!(trusted_owner_and_dir_mode(
            0, 0, 0o1777, euid, egid, true, true
        ));
    }

    #[test]
    fn non_node_failures_are_not_cached_as_unusable_and_preserve_containment_error() {
        use super::{is_unusable_node_probe, AotError, NodeRuntime};
        use std::path::Path;
        assert!(is_unusable_node_probe(
            "APP_NODE_PROBE_UNUSABLE: Permission denied (os error 13)"
        ));
        assert!(!is_unusable_node_probe(
            "offline compilation timed out; retry with the current runtime"
        ));
        assert!(!is_unusable_node_probe("compiler output reader stopped"));
        assert!(!is_unusable_node_probe(
            "APP_SANDBOX_LANDLOCK: host kernel lacks Landlock ABI"
        ));
        assert!(!is_unusable_node_probe(
            "APP_SANDBOX_APPLY: Operation not permitted"
        ));

        let sandbox_err = AotError::Compile("APP_SANDBOX_LANDLOCK: unavailable".into());
        let apply_err = AotError::Compile("APP_SANDBOX_APPLY: EPERM".into());
        let timeout_err = AotError::Compile(
            "offline compilation timed out; retry with the current runtime".into(),
        );
        let fake_worker = Path::new("/nonexistent/chariox-app-node-worker");

        assert!(NodeRuntime::is_sandbox_error(&sandbox_err));
        assert!(NodeRuntime::is_sandbox_error(&apply_err));
        assert!(!NodeRuntime::is_sandbox_error(&timeout_err));
        assert_eq!(
            NodeRuntime::unavailable_for_error(&sandbox_err, fake_worker, false),
            None
        );
        assert_eq!(
            NodeRuntime::unavailable_for_error(&apply_err, fake_worker, true),
            None
        );
        assert_eq!(
            NodeRuntime::unavailable_for_error(&timeout_err, fake_worker, false),
            None
        );
        assert_eq!(
            NodeRuntime::open_error_code(&sandbox_err, Some(fake_worker), false),
            "app_wasm_containment"
        );
        assert_eq!(
            NodeRuntime::open_error_code(&apply_err, Some(fake_worker), true),
            "app_wasm_containment"
        );
        assert_eq!(
            NodeRuntime::open_error_code(&timeout_err, Some(fake_worker), false),
            "app_aot_compile"
        );
        assert_eq!(
            NodeRuntime::open_error_code(&AotError::Incompatible, Some(fake_worker), false),
            "app_wasm_runtime"
        );
    }
}
