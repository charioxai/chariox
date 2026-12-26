// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

const VERSION_PROBE_CACHE_MAX_ENTRIES: usize = 64;
const VERSION_PROBE_NEGATIVE_TTL: Duration = Duration::from_secs(30);

struct CachedVersionEntry {
    value: Result<String, String>,
    recorded_at: Instant,
}

type VersionProbeKey = (String, String);
type VersionProbeFlightTable = HashMap<VersionProbeKey, Weak<Mutex<()>>>;

static VERSION_PROBE_CACHE: OnceLock<Mutex<HashMap<VersionProbeKey, CachedVersionEntry>>> =
    OnceLock::new();
static VERSION_PROBE_IN_FLIGHT: OnceLock<Mutex<VersionProbeFlightTable>> = OnceLock::new();

fn version_probe_flight_lock(key: &VersionProbeKey) -> Arc<Mutex<()>> {
    let table = VERSION_PROBE_IN_FLIGHT.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = table.lock().unwrap_or_else(|error| error.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(key).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key.clone(), Arc::downgrade(&lock));
    lock
}

fn lookup_cached_version_probe<E>(
    cache: &Mutex<HashMap<VersionProbeKey, CachedVersionEntry>>,
    key: &VersionProbeKey,
    from_cached_error: &mut Option<impl FnOnce(String) -> E>,
) -> Option<Result<String, E>> {
    let map = cache.lock().unwrap_or_else(|error| error.into_inner());
    let entry = map.get(key)?;
    match &entry.value {
        Ok(version) => Some(Ok(version.clone())),
        Err(message) if entry.recorded_at.elapsed() < VERSION_PROBE_NEGATIVE_TTL => {
            let convert = from_cached_error.take()?;
            Some(Err(convert(message.clone())))
        }
        Err(_) => None,
    }
}

/// Runs a provider CLI `--version` probe at most once per `(namespace, binary_revision)`.
/// `provider_executable_revision` fingerprints the canonical binary (`dev`, `ino`, `len`,
/// `mtime`) and sibling `package.json`, so an in-place upgrade invalidates the cache
/// immediately without restarting the kernel. Concurrent misses for the same key share
/// one in-flight probe. Failed probes are cached briefly so a broken binary cannot
/// hot-loop child spawns on idle polls.
pub fn cached_provider_version_probe<E>(
    namespace: &'static str,
    executable: &Path,
    probe: impl FnOnce() -> Result<String, E>,
    from_cached_error: impl FnOnce(String) -> E,
) -> Result<String, E>
where
    E: std::fmt::Display,
{
    let Some(revision) = provider_executable_revision(executable) else {
        return probe();
    };
    let key = (namespace.to_owned(), revision);
    let cache = VERSION_PROBE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut from_cached_error = Some(from_cached_error);
    if let Some(hit) = lookup_cached_version_probe(cache, &key, &mut from_cached_error) {
        return hit;
    }
    let flight_lock = version_probe_flight_lock(&key);
    let _flight = flight_lock
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(hit) = lookup_cached_version_probe(cache, &key, &mut from_cached_error) {
        return hit;
    }
    let result = probe();
    let recorded_at = Instant::now();
    let stored = match &result {
        Ok(version) => Ok(version.clone()),
        Err(error) => Err(error.to_string()),
    };
    let mut map = cache.lock().unwrap_or_else(|error| error.into_inner());
    if map.len() >= VERSION_PROBE_CACHE_MAX_ENTRIES && !map.contains_key(&key) {
        map.retain(|_, entry| {
            entry.value.is_ok() || entry.recorded_at.elapsed() < VERSION_PROBE_NEGATIVE_TTL
        });
        if map.len() >= VERSION_PROBE_CACHE_MAX_ENTRIES {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, entry)| entry.recorded_at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
    }
    map.insert(
        key,
        CachedVersionEntry {
            value: stored,
            recorded_at,
        },
    );
    result
}

/// Fingerprint of an installed provider CLI on disk so long-lived catalog
/// helpers and cached model lists notice an in-place upgrade without restarting
/// the kernel.
///
/// Tracks the canonicalized binary's metadata (`dev`, `ino`, `len`, `mtime`)
/// and, for package-managed JS/wrapper binaries (such as npm's `@openai/codex`
/// where `bin/codex.js` sits beside `../package.json`), the sibling
/// `package.json` metadata as well. Pure `stat`/`canonicalize`, no subprocess.
pub fn provider_executable_revision(path: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(path).ok()?;
    let bin_stamp = file_metadata_stamp(&canonical)?;
    let mut hasher = Sha256::new();
    hasher.update(b"bin:");
    hasher.update(canonical.as_os_str().as_encoded_bytes());
    hasher.update(b"|");
    hasher.update(bin_stamp.as_bytes());
    if let Some(package_json) = sibling_package_json(&canonical) {
        if let Some(pkg_stamp) = file_metadata_stamp(&package_json) {
            hasher.update(b"|pkg:");
            hasher.update(package_json.as_os_str().as_encoded_bytes());
            hasher.update(b"|");
            hasher.update(pkg_stamp.as_bytes());
        }
    }
    Some(format!("{:x}", hasher.finalize()))
}

/// Combined executable revision across the provider families relevant to a
/// catalog request. Uses non-retrying path resolution so missing CLIs never
/// trigger the transient-upgrade retry sleep.
pub fn provider_catalog_executables_revision(provider_filter: Option<&str>) -> String {
    let family = provider_filter.and_then(super::canonical_provider_family);
    let mut hasher = Sha256::new();
    for descriptor in super::PROVIDERS {
        if family.is_none() || family == Some(descriptor.id) {
            hash_provider_executable(&mut hasher, descriptor.id, (descriptor.peek_executable)());
        }
    }
    format!("{:x}", hasher.finalize())
}

fn hash_provider_executable(hasher: &mut Sha256, family: &str, path: Option<PathBuf>) {
    hasher.update(family.as_bytes());
    hasher.update(b"=");
    if let Some(revision) = path.as_deref().and_then(provider_executable_revision) {
        hasher.update(revision.as_bytes());
    } else {
        hasher.update(b"missing");
    }
    hasher.update(b";");
}

fn sibling_package_json(canonical_executable: &Path) -> Option<PathBuf> {
    let parent = canonical_executable.parent()?;
    if parent.file_name().and_then(|name| name.to_str()) == Some("bin") {
        if let Some(pkg_dir) = parent.parent() {
            let candidate = pkg_dir.join("package.json");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let direct = parent.join("package.json");
    direct.is_file().then_some(direct)
}

fn file_metadata_stamp(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(not(unix))]
    let identity = (0_u64, 0_u64);
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    Some(format!(
        "{}:{}:{}:{}",
        identity.0,
        identity.1,
        metadata.len(),
        modified_ns
    ))
}

/// Non-secret provider CLI binary and `PATH` overrides carried from a Project
/// Environment's `Variables` into one provider launch. Never serialized across
/// client or relay boundaries.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ProviderCliEnvironment {
    /// Raw `PATH` value from `Variables` (preserves `$PATH` / `${PATH}` placement).
    pub configured_path: Option<String>,
    /// Effective `PATH` merged against the host process `PATH`, anchored to the Room directory.
    pub effective_path: Option<String>,
    /// Explicit `CHARIOX_<PROVIDER>_BIN` overrides from `Variables`.
    pub binary_overrides: BTreeMap<String, String>,
}

impl ProviderCliEnvironment {
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_variables(variables: &[(String, String)]) -> Self {
        Self::from_variables_for_base(variables, None)
    }

    pub fn from_variables_for_base(
        variables: &[(String, String)],
        base_dir: Option<&Path>,
    ) -> Self {
        let mut env = Self::default();
        for (name, value) in variables {
            if name == "PATH" {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    env.configured_path = None;
                    env.effective_path = None;
                } else {
                    env.configured_path = Some(trimmed.to_string());
                    env.effective_path =
                        crate::project_environment::resolve_project_path_value_for_base(
                            trimmed,
                            base_dir,
                            std::env::var_os("PATH").as_deref(),
                        );
                }
            } else if crate::project_environment::is_project_environment_provider_cli_variable(name)
            {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    env.binary_overrides.remove(name);
                } else {
                    let resolved = crate::project_environment::resolve_project_relative_path(
                        PathBuf::from(trimmed),
                        base_dir,
                    );
                    env.binary_overrides
                        .insert(name.clone(), resolved.display().to_string());
                }
            }
        }
        env
    }

    pub fn binary_override(&self, env_var: &str) -> Option<&str> {
        self.binary_overrides
            .get(env_var)
            .map(String::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }

    /// Resolves an explicit `CHARIOX_<PROVIDER>_BIN` override against `base_dir` if still relative.
    pub fn binary_override_path(&self, env_var: &str, base_dir: Option<&Path>) -> Option<PathBuf> {
        self.binary_override(env_var).map(|raw| {
            crate::project_environment::resolve_project_relative_path(PathBuf::from(raw), base_dir)
        })
    }

    /// Directories configured before and after `$PATH` / `${PATH}` in the Project Environment,
    /// with any relative entries anchored to `base_dir`.
    pub fn path_search_dirs_for(&self, base_dir: Option<&Path>) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let Some(configured) = self.configured_path.as_deref() else {
            return (Vec::new(), Vec::new());
        };
        let (before, after, _) = crate::project_environment::split_project_path_entries(configured);
        let anchor = |entries: Vec<PathBuf>| -> Vec<PathBuf> {
            entries
                .into_iter()
                .map(|entry| {
                    crate::project_environment::resolve_project_relative_path(entry, base_dir)
                })
                .collect()
        };
        (anchor(before), anchor(after))
    }

    /// Applies effective `PATH` and explicit `CHARIOX_*_BIN` pins to a launched provider's env,
    /// anchoring any relative entries to `base_dir` so they stay valid across `chdir`.
    pub fn apply_to_process_env(
        &self,
        env: &mut BTreeMap<String, String>,
        base_dir: Option<&Path>,
    ) {
        let path = self
            .configured_path
            .as_deref()
            .and_then(|configured| {
                crate::project_environment::resolve_project_path_value_for_base(
                    configured,
                    base_dir,
                    std::env::var_os("PATH").as_deref(),
                )
            })
            .or_else(|| self.effective_path.clone());
        if let Some(path) = path.filter(|p| !p.is_empty()) {
            env.insert("PATH".to_string(), path);
        }
        for (name, value) in &self.binary_overrides {
            if !value.is_empty() {
                let resolved = crate::project_environment::resolve_project_relative_path(
                    PathBuf::from(value),
                    base_dir,
                );
                env.insert(name.clone(), resolved.display().to_string());
            }
        }
    }
}

/// Where a user-level install puts a provider CLI that is not on the PATH of a
/// kernel started by a service manager.
pub fn standard_install_candidates(executable: &str) -> Vec<PathBuf> {
    let name = format!("{executable}{}", std::env::consts::EXE_SUFFIX);
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".local/bin").join(&name));
        candidates.push(home.join(".npm-global/bin").join(&name));
        candidates.push(home.join(".bun/bin").join(&name));
        if executable == "claude" {
            candidates.push(home.join(".claude/local").join(&name));
        }
        if executable == "opencode" {
            candidates.push(home.join(".opencode/bin").join(&name));
        }
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin").join(&name));
    candidates
}

const TRANSIENT_RETRY_WINDOW: Duration = Duration::from_secs(5);
const TRANSIENT_RETRY_INTERVAL: Duration = Duration::from_millis(100);

pub struct ExecutableResolutionState {
    adapter_key: &'static str,
    resolved_once: AtomicBool,
}

impl ExecutableResolutionState {
    pub const fn new(adapter_key: &'static str) -> Self {
        Self {
            adapter_key,
            resolved_once: AtomicBool::new(false),
        }
    }

    pub fn resolve(&self, mut resolver: impl FnMut() -> Option<PathBuf>) -> Option<PathBuf> {
        if let Some(path) = resolver() {
            self.resolved_once.store(true, Ordering::Relaxed);
            return Some(path);
        }
        if !self.resolved_once.load(Ordering::Relaxed) {
            return None;
        }

        let started = Instant::now();
        crate::logging::info_with_fields(
            "daemon.provider",
            "provider executable temporarily unavailable; retrying",
            serde_json::json!({ "adapter_key": self.adapter_key }),
        );
        while started.elapsed() < TRANSIENT_RETRY_WINDOW {
            thread::sleep(TRANSIENT_RETRY_INTERVAL);
            if let Some(path) = resolver() {
                self.resolved_once.store(true, Ordering::Relaxed);
                crate::logging::info_with_fields(
                    "daemon.provider",
                    "provider executable recovered after transient replacement",
                    serde_json::json!({
                        "adapter_key": self.adapter_key,
                        "elapsed_ms": started.elapsed().as_millis(),
                    }),
                );
                return Some(path);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;

    use super::ExecutableResolutionState;

    #[test]
    fn missing_executable_fails_immediately_before_any_successful_resolution() {
        let state = ExecutableResolutionState::new("test");
        let calls = Cell::new(0);

        let resolved = state.resolve(|| {
            calls.set(calls.get() + 1);
            None
        });

        assert_eq!(resolved, None);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn retries_a_transient_gap_after_a_successful_resolution() {
        let state = ExecutableResolutionState::new("test");
        let expected = PathBuf::from("/tmp/provider");
        assert_eq!(
            state.resolve(|| Some(expected.clone())),
            Some(expected.clone())
        );

        let calls = Cell::new(0);
        let resolved = state.resolve(|| {
            calls.set(calls.get() + 1);
            (calls.get() >= 3).then(|| expected.clone())
        });

        assert_eq!(resolved, Some(expected));
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn provider_executable_revision_detects_binary_symlink_and_package_json_upgrades() {
        let root = crate::test_support::TestTempDir::new("provider-exe-rev");
        let pkg = root.path().join("pkg-v1");
        let bin_dir = pkg.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let entry = bin_dir.join("codex.js");
        let package_json = pkg.join("package.json");
        std::fs::write(&entry, "#!/usr/bin/env node\n// v1\n").unwrap();
        std::fs::write(
            &package_json,
            r#"{"name":"@openai/codex","version":"0.170.0"}"#,
        )
        .unwrap();

        let rev_v1 = super::provider_executable_revision(&entry).expect("v1 revision");
        assert_eq!(
            super::provider_executable_revision(&entry).as_deref(),
            Some(rev_v1.as_str()),
            "unchanged executable must produce a stable revision"
        );

        // 1. npm-style package upgrade where package.json changes even if wrapper script does not.
        std::fs::write(
            &package_json,
            r#"{"name":"@openai/codex","version":"0.177.3","extra":true}"#,
        )
        .unwrap();
        let rev_pkg_updated =
            super::provider_executable_revision(&entry).expect("pkg-updated revision");
        assert_ne!(
            rev_pkg_updated, rev_v1,
            "updating sibling ../package.json must change executable revision"
        );

        // 2. Direct binary replacement in place.
        std::fs::write(
            &entry,
            "#!/usr/bin/env node\n// v2 with new model catalog\n",
        )
        .unwrap();
        let rev_bin_replaced =
            super::provider_executable_revision(&entry).expect("bin-replaced revision");
        assert_ne!(
            rev_bin_replaced, rev_pkg_updated,
            "replacing binary contents must change executable revision"
        );

        // 3. Symlink retargeting (e.g. Homebrew or npm global bin link).
        #[cfg(unix)]
        {
            let pkg_v2 = root.path().join("pkg-v2");
            std::fs::create_dir_all(pkg_v2.join("bin")).unwrap();
            let entry_v2 = pkg_v2.join("bin").join("codex.js");
            std::fs::write(
                &entry_v2,
                "#!/usr/bin/env node\n// v2 with new model catalog\n",
            )
            .unwrap();
            let link = root.path().join("codex");
            std::os::unix::fs::symlink(&entry, &link).unwrap();
            let rev_link_v1 = super::provider_executable_revision(&link).expect("link v1");
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&entry_v2, &link).unwrap();
            let rev_link_v2 = super::provider_executable_revision(&link).expect("link v2");
            assert_ne!(
                rev_link_v2, rev_link_v1,
                "retargeting symlink to a new version directory must change executable revision"
            );
        }
    }

    #[test]
    fn row_2113_standard_install_candidates_for_opencode_includes_npm_global_and_opencode_bin() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let home = crate::test_support::TestTempDir::new("opencode-std-candidates");
        std::env::set_var("HOME", home.path());
        let name = format!("opencode{}", std::env::consts::EXE_SUFFIX);

        let candidates = super::standard_install_candidates("opencode");
        assert_eq!(
            candidates,
            vec![
                home.path().join(".local/bin").join(&name),
                home.path().join(".npm-global/bin").join(&name),
                home.path().join(".bun/bin").join(&name),
                home.path().join(".opencode/bin").join(&name),
                PathBuf::from("/opt/homebrew/bin").join(&name),
            ]
        );
        let codex_name = format!("codex{}", std::env::consts::EXE_SUFFIX);
        assert!(
            !super::standard_install_candidates("codex")
                .contains(&home.path().join(".opencode/bin").join(&codex_name)),
            "opencode-specific bin dir must only apply to opencode"
        );
    }

    #[test]
    fn cached_provider_version_probe_coalesces_concurrent_misses() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};
        use std::time::Duration;

        let root = crate::test_support::TestTempDir::new("provider-version-single-flight");
        let bin = root.path().join("opencode");
        std::fs::write(&bin, "#!/bin/sh\necho opencode v2.6.7\n").unwrap();

        let probes = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let bin = bin.clone();
                let probes = Arc::clone(&probes);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    super::cached_provider_version_probe(
                        "row2336_version_single_flight",
                        &bin,
                        || {
                            probes.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(80));
                            Ok::<_, String>("opencode v2.6.7".to_string())
                        },
                        |message| message,
                    )
                    .unwrap()
                })
            })
            .collect();
        for handle in handles {
            assert_eq!(handle.join().unwrap(), "opencode v2.6.7");
        }
        assert_eq!(
            probes.load(Ordering::SeqCst),
            1,
            "concurrent version probes for the same binary must share one start"
        );
    }
}
