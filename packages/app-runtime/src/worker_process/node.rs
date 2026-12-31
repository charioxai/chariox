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
    time::Duration,
};

const MIN_SUPPORTED_NODE_MAJOR: u32 = 22;
const NODE_VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CACHED_NODE_PROBES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NodeVersionCacheKey {
    path: PathBuf,
    dev: u64,
    ino: u64,
    size: u64,
    mtime_secs: i64,
    mtime_nsec: i64,
    ctime_secs: i64,
    ctime_nsec: i64,
}

static NODE_VERSION_CACHE: OnceLock<Mutex<HashMap<NodeVersionCacheKey, bool>>> = OnceLock::new();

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

/// Returns whether the first 4 bytes of a regular file match the host OS's native executable
/// binary header (ELF on Linux, Mach-O / Fat Mach-O on macOS). Wrapper scripts (such as
/// `#!/bin/sh` or `asdf`/`nodenv` shims) are rejected because contained Node workers cannot
/// execute them.
fn is_native_executable_magic(magic: [u8; 4]) -> bool {
    #[cfg(target_os = "linux")]
    {
        magic == [0x7f, b'E', b'L', b'F']
    }
    #[cfg(target_os = "macos")]
    {
        matches!(
            magic,
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0xbe, 0xba, 0xfe, 0xca]
                | [0xca, 0xfe, 0xba, 0xbf]
                | [0xbf, 0xba, 0xfe, 0xca]
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        !magic.starts_with(b"#!")
    }
}

/// Verifies that `path` is an absolute path to a trusted native executable regular file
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
    // Pre-check regular file before opening so a FIFO can never block `File::open`.
    let pre_meta = std::fs::metadata(&canonical).ok()?;
    if !pre_meta.is_file() {
        return None;
    }
    // Check ownership, permissions, and native executable header on one open descriptor.
    let mut file = File::open(&canonical).ok()?;
    let meta = file.metadata().ok()?;
    let trusted_file = meta.is_file()
        && meta.dev() == pre_meta.dev()
        && meta.ino() == pre_meta.ino()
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
    if !trusted_file {
        return None;
    }
    let mut magic = [0u8; 4];
    (file.read_exact(&mut magic).is_ok() && is_native_executable_magic(magic)).then_some(canonical)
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

fn node_version_cache_key(canonical: &Path) -> Option<NodeVersionCacheKey> {
    let meta = std::fs::metadata(canonical).ok()?;
    Some(NodeVersionCacheKey {
        path: canonical.to_path_buf(),
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.len(),
        mtime_secs: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime_secs: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    })
}

/// Verifies directory/file trust and probes `node --version` (`>= 22`) with a short timeout,
/// caching the verdict per `(canonical_path, dev, ino, size, mtime, ctime)` without holding
/// any lock across exec, and re-checking file identity after exec before caching.
fn probe_supported_node_binary(path: &Path) -> Result<PathBuf, AotError> {
    let canonical = verify_trusted_node_binary(path).ok_or(AotError::Runtime)?;
    let before_key = node_version_cache_key(&canonical);
    if let Some(key) = before_key.as_ref() {
        let cached = NODE_VERSION_CACHE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .ok()
            .and_then(|map| map.get(key).copied());
        if let Some(supported) = cached {
            return if supported {
                Ok(canonical)
            } else {
                Err(AotError::Incompatible)
            };
        }
    }

    let output = compile::run_with_timeout(
        &canonical,
        &["--version"],
        &[],
        256,
        NODE_VERSION_PROBE_TIMEOUT,
    )
    .map_err(|err| match err {
        AotError::Io(_) | AotError::Compile(_) | AotError::Limit => AotError::Incompatible,
        other => other,
    })?;
    let version = String::from_utf8_lossy(&output);
    let supported = parse_supported_node_major(&version).is_some();
    let after_key = node_version_cache_key(&canonical);
    if let (Some(key), Some(after)) = (before_key, after_key) {
        if key == after {
            if let Ok(mut map) = NODE_VERSION_CACHE
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
            {
                if map.len() >= MAX_CACHED_NODE_PROBES {
                    map.clear();
                }
                map.insert(key, supported);
            }
        }
    }
    if supported {
        Ok(canonical)
    } else {
        Err(AotError::Incompatible)
    }
}

fn setup_node_bin_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty())?;
    let path = PathBuf::from(home).join(".local/share/chariox/node/bin");
    path.is_absolute().then_some(path)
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
    if let Some(setup_dir) = setup_node_bin_dir() {
        if !search_dirs.contains(&setup_dir) {
            search_dirs.push(setup_dir);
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

impl NodeRuntime {
    /// Open and verify an installed `chariox-app-node-worker` binary together
    /// with a pinned Node.js LTS executable.
    pub fn open(program: &Path, node_binary: &Path) -> Result<Self, AotError> {
        let mut installed = open_worker(program)?;
        let canonical_node = verify_trusted_node_binary(node_binary).ok_or(AotError::Runtime)?;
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
        let output = compile::run(&verified, &["identity", "--node", node_arg], &[], 16 * 1024)?;
        let identity: NodeRuntimeIdentity =
            serde_json::from_slice(&output).map_err(|_| AotError::Incompatible)?;
        if identity.worker_build != build || identity.node_sha256 != expected_node_sha {
            return Err(AotError::Integrity);
        }
        if parse_supported_node_major(&identity.node_version).is_none() {
            return Err(AotError::Incompatible);
        }
        Ok(Self {
            executable,
            #[cfg(target_os = "macos")]
            copy,
            node_binary: canonical_node,
            identity,
        })
    }

    /// Resolve one verified, supported (`>= v22`) Node.js executable in strict precedence:
    /// 1. Explicit `explicit_node` (`CHARIOX_NODE_BIN`), if non-empty (fails closed if invalid or `< 22`).
    /// 2. Sibling `<parent>/node`, if present, trusted, and `>= 22`.
    /// 3. First trusted `node` on `path_env` that satisfies `>= 22`.
    pub fn resolve_supported_node_in(
        parent: &Path,
        explicit_node: Option<&OsStr>,
        path_env: Option<&OsStr>,
    ) -> Result<PathBuf, AotError> {
        if let Some(explicit) = explicit_node.filter(|value| !value.is_empty()) {
            return probe_supported_node_binary(Path::new(explicit));
        }

        let candidates = collect_trusted_node_candidates(parent, path_env);
        let mut last_error = AotError::Runtime;
        for candidate in candidates {
            match probe_supported_node_binary(&candidate) {
                Ok(canonical) => return Ok(canonical),
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }

    /// Single kernel-wide chooser for a trusted Node.js `>= 22` executable, shared by
    /// Apps, the browser controller, and provider hooks. Never returns a Node older than 22.
    pub fn resolve_supported_node_for_kernel() -> Result<PathBuf, AotError> {
        let kernel = std::env::current_exe()?;
        let parent = kernel.parent().ok_or(AotError::Incompatible)?;
        let explicit = std::env::var_os("CHARIOX_NODE_BIN");
        if explicit.as_deref().is_some_and(|value| !value.is_empty()) {
            return Self::resolve_supported_node_in(parent, explicit.as_deref(), None);
        }
        let joined = kernel_node_search_path();
        Self::resolve_supported_node_in(parent, None, joined.as_deref())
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
            let canonical = probe_supported_node_binary(Path::new(explicit))?;
            return Self::open(&worker, &canonical);
        }

        let candidates = collect_trusted_node_candidates(parent, path_env);

        let mut last_error = AotError::Runtime;
        for candidate in candidates {
            match probe_supported_node_binary(&candidate)
                .and_then(|canonical| Self::open(&worker, &canonical))
            {
                Ok(runtime) => return Ok(runtime),
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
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

    /// What to repair on this machine, or `None` when `beside_kernel` opens.
    pub fn unavailable_beside_kernel() -> Option<NodeUnavailable> {
        Self::beside_kernel().err()?;
        let worker = std::env::current_exe()
            .ok()
            .and_then(|kernel| Some(kernel.parent()?.join("chariox-app-node-worker")));
        let configured = std::env::var_os("CHARIOX_NODE_BIN").is_some_and(|node| !node.is_empty());
        Some(worker.map_or(NodeUnavailable::Worker, |worker| {
            Self::unavailable(&worker, configured)
        }))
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

    #[cfg(unix)]
    fn compile_native_node_stub(
        dir: &std::path::Path,
        name: &str,
        c_source: &str,
    ) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let src = dir.join(format!("{name}.c"));
        let bin = dir.join(name);
        std::fs::write(&src, c_source).unwrap();
        let compiler = std::env::var_os("CC").unwrap_or_else(|| std::ffi::OsString::from("cc"));
        let status = std::process::Command::new(compiler)
            .args(["-O0", "-o"])
            .arg(&bin)
            .arg(&src)
            .status()
            .expect("cc must be available to compile native test stub");
        let _ = std::fs::remove_file(&src);
        assert!(status.success(), "cc failed compiling test stub {name}");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[cfg(unix)]
    static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    #[test]
    fn row3110_apps_candidates_include_setup_node_behind_node_20() {
        use super::{NodeCandidateSource, NodeRuntime};
        use std::os::unix::fs::PermissionsExt;

        let _env_lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        struct RestoreEnv {
            path: Option<std::ffi::OsString>,
            home: Option<std::ffi::OsString>,
            explicit: Option<std::ffi::OsString>,
        }
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match &self.path {
                    Some(v) => std::env::set_var("PATH", v),
                    None => std::env::remove_var("PATH"),
                }
                match &self.home {
                    Some(v) => std::env::set_var("HOME", v),
                    None => std::env::remove_var("HOME"),
                }
                match &self.explicit {
                    Some(v) => std::env::set_var("CHARIOX_NODE_BIN", v),
                    None => std::env::remove_var("CHARIOX_NODE_BIN"),
                }
            }
        }
        let _restore = RestoreEnv {
            path: std::env::var_os("PATH"),
            home: std::env::var_os("HOME"),
            explicit: std::env::var_os("CHARIOX_NODE_BIN"),
        };

        let root =
            std::env::temp_dir().join(format!("chariox-r3110-app-node-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let _guard = RemoveOnDrop(root.clone());
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();

        let node20_dir = root.join("bin20");
        let home_dir = root.join("home");
        let setup_node_dir = home_dir.join(".local/share/chariox/node/bin");
        std::fs::create_dir_all(&node20_dir).unwrap();
        std::fs::create_dir_all(&setup_node_dir).unwrap();
        std::fs::set_permissions(&node20_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&home_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        compile_native_node_stub(
            &node20_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v20.20.2\");return 0;}\n",
        );
        let setup_node = compile_native_node_stub(
            &setup_node_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v24.20.0\");return 0;}\n",
        );
        let canonical_setup = std::fs::canonicalize(&setup_node).unwrap();

        std::env::remove_var("CHARIOX_NODE_BIN");
        std::env::set_var("HOME", &home_dir);
        std::env::set_var("PATH", &node20_dir);

        let NodeCandidateSource::Discovered(candidates) =
            NodeRuntime::trusted_node_candidates_for_kernel().unwrap()
        else {
            panic!("expected discovered candidates");
        };
        assert!(
            candidates.contains(&canonical_setup),
            "kernel Node candidates must include Setup's own Node behind Node 20 in PATH; got: {candidates:?}"
        );

        // With Node 20 in front of Setup's Node 24 on PATH (the Setup service PATH layout),
        // the shared chooser skips Node 20 and selects Setup's Node 24 (ahead of system fallbacks).
        std::env::set_var(
            "PATH",
            std::env::join_paths([&node20_dir, &setup_node_dir]).unwrap(),
        );
        assert_eq!(
            NodeRuntime::resolve_supported_node_for_kernel().unwrap(),
            canonical_setup,
            "shared Node chooser must skip Node 20 and pick Setup's Node 24"
        );
    }

    #[cfg(unix)]
    #[test]
    fn row3110_resolve_supported_node_skips_node_20_and_caches_probe_by_size_and_mtime() {
        use super::NodeRuntime;
        use crate::release_store::aot_cache::AotError;
        use std::os::unix::fs::PermissionsExt;

        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let root =
            std::env::temp_dir().join(format!("chariox-r3110-node-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let _guard = RemoveOnDrop(root.clone());
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();

        let empty_parent = root.join("kernel-bin");
        let node20_dir = root.join("bin20");
        let node24_dir = root.join("bin24");
        let count_file = root.join("probe-count");
        std::fs::create_dir_all(&empty_parent).unwrap();
        std::fs::create_dir_all(&node20_dir).unwrap();
        std::fs::create_dir_all(&node24_dir).unwrap();

        compile_native_node_stub(
            &node20_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v20.20.2\");return 0;}\n",
        );
        let count_c = count_file
            .to_str()
            .unwrap()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let node24 = compile_native_node_stub(
            &node24_dir,
            "node",
            &format!(
                "#include <stdio.h>\nint main(void){{FILE *f=fopen(\"{count_c}\",\"a\");if(f){{fputs(\"x\\n\",f);fclose(f);}}puts(\"v24.20.0\");return 0;}}\n"
            ),
        );
        let canonical24 = std::fs::canonicalize(&node24).unwrap();

        // 1. Native Node 20 alone is never returned.
        let only_20 = std::env::join_paths([&node20_dir]).unwrap();
        assert!(matches!(
            NodeRuntime::resolve_supported_node_in(&empty_parent, None, Some(only_20.as_os_str())),
            Err(AotError::Incompatible)
        ));

        // 2. Native Node 20 before native Node 24 skips Node 20 and selects Node 24.
        let path_20_then_24 = std::env::join_paths([&node20_dir, &node24_dir]).unwrap();
        assert_eq!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(path_20_then_24.as_os_str()),
            )
            .unwrap(),
            canonical24
        );
        assert_eq!(
            std::fs::read_to_string(&count_file)
                .unwrap()
                .lines()
                .count(),
            1
        );

        // 3. Second lookup uses the (path, size, mtime) cache without spawning again.
        assert_eq!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(path_20_then_24.as_os_str()),
            )
            .unwrap(),
            canonical24
        );
        assert_eq!(
            std::fs::read_to_string(&count_file)
                .unwrap()
                .lines()
                .count(),
            1,
            "unchanged binary must hit the version cache instead of re-probing"
        );

        // 4. Replacing the binary (different size) invalidates the cache and re-probes.
        compile_native_node_stub(
            &node24_dir,
            "node",
            &format!(
                "#include <stdio.h>\nstatic const char pad[8192] = {{1}};\nint main(void){{FILE *f=fopen(\"{count_c}\",\"a\");if(f){{fputs(\"x\\n\",f);fclose(f);}}if(pad[0])puts(\"v20.19.0\");return 0;}}\n"
            ),
        );
        assert!(matches!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(path_20_then_24.as_os_str()),
            ),
            Err(AotError::Incompatible)
        ));
        assert_eq!(
            std::fs::read_to_string(&count_file)
                .unwrap()
                .lines()
                .count(),
            2,
            "modified binary must invalidate the version cache and re-probe"
        );
    }

    #[cfg(unix)]
    #[test]
    fn row3110_wrapper_script_is_skipped_and_explicit_script_refused() {
        use super::NodeRuntime;
        use crate::release_store::aot_cache::AotError;
        use std::os::unix::fs::PermissionsExt;

        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let root =
            std::env::temp_dir().join(format!("chariox-r3110-node-script-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let _guard = RemoveOnDrop(root.clone());
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();

        let empty_parent = root.join("kernel-bin");
        let script_dir = root.join("script-bin");
        let node20_dir = root.join("bin20");
        let node22_dir = root.join("bin22");
        let script_sentinel = root.join("script-ran");
        std::fs::create_dir_all(&empty_parent).unwrap();
        std::fs::create_dir_all(&script_dir).unwrap();
        std::fs::create_dir_all(&node20_dir).unwrap();
        std::fs::create_dir_all(&node22_dir).unwrap();

        let script_node = script_dir.join("node");
        std::fs::write(
            &script_node,
            format!(
                "#!/bin/sh\ntouch '{}'\necho v22.22.1\n",
                script_sentinel.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script_node, std::fs::Permissions::from_mode(0o755)).unwrap();

        compile_native_node_stub(
            &node20_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v20.20.2\");return 0;}\n",
        );
        let real_node22 = compile_native_node_stub(
            &node22_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v22.22.1\");return 0;}\n",
        );
        let canonical22 = std::fs::canonicalize(&real_node22).unwrap();

        // 1. A wrapper script answering --version with v22 first, real Node 22 second:
        //    the script is skipped without execution and the real Node 22 is chosen.
        let script_then_real = std::env::join_paths([&script_dir, &node22_dir]).unwrap();
        assert_eq!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(script_then_real.as_os_str()),
            )
            .unwrap(),
            canonical22
        );
        assert!(
            !script_sentinel.exists(),
            "wrapper script must be rejected before spawning --version"
        );

        // 2. Only a wrapper script on PATH returns a plain "no Node" error (not a crash).
        let only_script = std::env::join_paths([&script_dir]).unwrap();
        assert!(matches!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(only_script.as_os_str()),
            ),
            Err(AotError::Runtime)
        ));
        assert!(!script_sentinel.exists());

        // 3. Too-old native Node 20 before script before real Node 22 still selects real Node 22.
        let old_script_real =
            std::env::join_paths([&node20_dir, &script_dir, &node22_dir]).unwrap();
        assert_eq!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(old_script_real.as_os_str()),
            )
            .unwrap(),
            canonical22
        );

        // 4. Explicit CHARIOX_NODE_BIN pointing to a script is refused with no fallback to PATH.
        assert!(matches!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                Some(script_node.as_os_str()),
                Some(script_then_real.as_os_str()),
            ),
            Err(AotError::Runtime)
        ));
        assert!(!script_sentinel.exists());
    }

    #[cfg(unix)]
    #[test]
    fn row3110_cache_invalidates_on_inode_replace_repair_removal_and_timeout_skips() {
        use super::NodeRuntime;
        use crate::release_store::aot_cache::AotError;
        use std::os::unix::fs::PermissionsExt;

        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let root = std::env::temp_dir().join(format!(
            "chariox-r3110-node-cache-edge-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let _guard = RemoveOnDrop(root.clone());
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();

        let empty_parent = root.join("kernel-bin");
        let swap_dir = root.join("swap-bin");
        let hang_dir = root.join("hang-bin");
        let stage_dir = root.join("stage");
        std::fs::create_dir_all(&empty_parent).unwrap();
        std::fs::create_dir_all(&swap_dir).unwrap();
        std::fs::create_dir_all(&hang_dir).unwrap();
        std::fs::create_dir_all(&stage_dir).unwrap();

        // 1. Start with a Node 20 binary at swap_dir/node (cached as false), then atomically
        //    replace it with an equal-length Node 24 binary (different inode) and verify repair
        //    flips cached false -> true without stale cache hit.
        let v20 = compile_native_node_stub(
            &swap_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v20.20.2\");return 0;}\n",
        );
        let v24_staged = compile_native_node_stub(
            &stage_dir,
            "node-v24",
            "#include <stdio.h>\nint main(void){puts(\"v24.20.2\");return 0;}\n",
        );
        let only_swap = std::env::join_paths([&swap_dir]).unwrap();
        assert!(matches!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(only_swap.as_os_str())
            ),
            Err(AotError::Incompatible)
        ));
        std::fs::rename(&v24_staged, &v20).unwrap();
        let canonical_repaired = std::fs::canonicalize(&v20).unwrap();
        assert_eq!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(only_swap.as_os_str())
            )
            .unwrap(),
            canonical_repaired,
            "atomic inode replacement (v20 -> v24) must invalidate cached negative probe"
        );

        // 2. Removing the cached binary immediately stops matching it.
        std::fs::remove_file(&v20).unwrap();
        assert!(matches!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(only_swap.as_os_str())
            ),
            Err(AotError::Runtime)
        ));

        // 3. A hanging native candidate ahead of real Node 24 times out cleanly and falls through.
        compile_native_node_stub(
            &hang_dir,
            "node",
            "#include <unistd.h>\nint main(void){sleep(30);return 0;}\n",
        );
        let node24 = compile_native_node_stub(
            &swap_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v24.20.2\");return 0;}\n",
        );
        let canonical24 = std::fs::canonicalize(&node24).unwrap();
        let hang_then_24 = std::env::join_paths([&hang_dir, &swap_dir]).unwrap();
        assert_eq!(
            NodeRuntime::resolve_supported_node_in(
                &empty_parent,
                None,
                Some(hang_then_24.as_os_str()),
            )
            .unwrap(),
            canonical24,
            "stalling Node candidate must time out and fall through to next supported Node"
        );
    }
}
