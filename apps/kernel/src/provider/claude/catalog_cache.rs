//! In-memory and on-disk cache for Claude Code's native model catalog.
//!
//! Probing `claude -p --input-format stream-json ...` spawns a full Claude CLI
//! process (~2.2 s CPU on ARM64). Caching successful probe results in memory
//! and on disk (`0600` under `private_runtime_state_root()/cache/claude-catalog/`)
//! avoids repeatedly spawning `claude -p` during background catalog refreshes.
//! Any executable upgrade, config/credential file stamp change, explicit profile
//! invalidation, or TTL expiry forces a fresh probe.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::provider::OpenCodeProviderCatalog;

const CLAUDE_CATALOG_CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
const CACHE_SCHEMA_VERSION: u32 = 1;
const CATALOG_CACHE_DIR: &str = "cache/claude-catalog";

const FINGERPRINT_PATH_ENV_VARS: &[&str] = &[
    "CLAUDE_CONFIG_DIR",
    "HOME",
    "CHARIOX_CLAUDE_CONFIG",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_MODEL",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    modified_unix_ns: Option<u128>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ClaudeCatalogFingerprint {
    owner_user_id: String,
    account_profile: String,
    executable_revision: String,
    env_paths: BTreeMap<String, String>,
    file_stamps: BTreeMap<String, Option<FileStamp>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskCatalogEntry {
    schema_version: u32,
    cached_at_unix_ms: u64,
    fingerprint: ClaudeCatalogFingerprint,
    catalog: OpenCodeProviderCatalog,
}

#[derive(Clone)]
struct MemoryCatalogEntry {
    fetched_at: Instant,
    initial_age: Duration,
    expires_at: Instant,
    fingerprint: ClaudeCatalogFingerprint,
    catalog: OpenCodeProviderCatalog,
    disk_path: PathBuf,
}

#[derive(Default)]
struct ClaudeCatalogCacheState {
    catalog: BTreeMap<(PathBuf, String, String), MemoryCatalogEntry>,
    profile_generation: BTreeMap<(String, String), u64>,
    invalidated_at_unix_ms: BTreeMap<(String, String), u64>,
    known_disk_paths: BTreeMap<(String, String), BTreeSet<PathBuf>>,
    in_flight: BTreeMap<(PathBuf, String, String), Weak<Mutex<()>>>,
}

static CLAUDE_CATALOG_CACHE: OnceLock<Mutex<ClaudeCatalogCacheState>> = OnceLock::new();

fn lock_cache() -> std::sync::MutexGuard<'static, ClaudeCatalogCacheState> {
    CLAUDE_CATALOG_CACHE
        .get_or_init(|| Mutex::new(ClaudeCatalogCacheState::default()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn catalog_flight_lock(mem_key: &(PathBuf, String, String)) -> Arc<Mutex<()>> {
    let mut state = lock_cache();
    state.in_flight.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = state.in_flight.get(mem_key).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    state
        .in_flight
        .insert(mem_key.clone(), Arc::downgrade(&lock));
    lock
}

fn memory_entry_fresh(
    entry: &MemoryCatalogEntry,
    fingerprint: &ClaudeCatalogFingerprint,
    max_age: Option<Duration>,
) -> bool {
    let age = entry.fetched_at.elapsed().saturating_add(entry.initial_age);
    entry.fingerprint == *fingerprint
        && Instant::now() < entry.expires_at
        && max_age.is_none_or(|limit| age < limit)
}

fn disk_entry_within_max_age(
    cached_at_unix_ms: u64,
    now_unix_ms: u64,
    max_age: Option<Duration>,
) -> bool {
    let Some(limit) = max_age else {
        return true;
    };
    if cached_at_unix_ms > now_unix_ms {
        return false;
    }
    u128::from(now_unix_ms - cached_at_unix_ms) < limit.as_millis()
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(not(unix))]
    let (dev, ino) = (0_u64, 0_u64);
    let modified_unix_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos());
    Some(FileStamp {
        dev,
        ino,
        len: metadata.len(),
        modified_unix_ns,
    })
}

fn effective_env(environment: &BTreeMap<String, String>, key: &str) -> Option<String> {
    environment
        .get(key)
        .cloned()
        .or_else(|| std::env::var(key).ok())
        .filter(|value| !value.is_empty())
}

fn build_fingerprint(
    executable: &Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Option<ClaudeCatalogFingerprint> {
    let executable_revision = crate::provider::provider_executable_revision(executable)?;

    let mut env_paths = BTreeMap::new();
    for key in FINGERPRINT_PATH_ENV_VARS {
        if let Some(value) = effective_env(environment, key) {
            env_paths.insert((*key).to_string(), value);
        }
    }

    let mut watched_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    // `.claude.json` is Claude Code's mutable runtime/telemetry state rewritten on every
    // CLI startup (including `probe_claude_models` itself) and every agent turn, so watching
    // it would self-invalidate the cache immediately after every probe.
    if let Some(config_dir) = env_paths.get("CLAUDE_CONFIG_DIR").map(PathBuf::from) {
        watched_files.insert(
            "dir_credentials".into(),
            config_dir.join(".credentials.json"),
        );
        watched_files.insert("dir_settings".into(), config_dir.join("settings.json"));
        watched_files.insert(
            "dir_settings_local".into(),
            config_dir.join("settings.local.json"),
        );
    }
    if let Some(home) = env_paths.get("HOME").map(PathBuf::from) {
        watched_files.insert(
            "home_credentials".into(),
            home.join(".claude/.credentials.json"),
        );
        watched_files.insert("home_settings".into(), home.join(".claude/settings.json"));
        watched_files.insert(
            "home_settings_local".into(),
            home.join(".claude/settings.local.json"),
        );
    }
    if let Some(explicit_config) = env_paths.get("CHARIOX_CLAUDE_CONFIG").map(PathBuf::from) {
        watched_files.insert("explicit_config".into(), explicit_config);
    }

    let file_stamps = watched_files
        .into_iter()
        .map(|(label, path)| (label, file_stamp(&path)))
        .collect();

    Some(ClaudeCatalogFingerprint {
        owner_user_id: owner_user_id.to_string(),
        account_profile: account_profile.to_string(),
        executable_revision,
        env_paths,
        file_stamps,
    })
}

fn disk_path(state_root: &Path, owner_user_id: &str, account_profile: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    for part in [owner_user_id, account_profile] {
        hasher.update(part.as_bytes());
        hasher.update(b"\0");
    }
    state_root
        .join(CATALOG_CACHE_DIR)
        .join(format!("{:x}.json", hasher.finalize()))
}

fn remaining_disk_ttl(
    cached_at_unix_ms: u64,
    now_unix_ms: u64,
    invalidated_floor_ms: Option<u64>,
) -> Option<Duration> {
    if invalidated_floor_ms.is_some_and(|floor| cached_at_unix_ms <= floor) {
        return None;
    }
    if cached_at_unix_ms > now_unix_ms {
        return None;
    }
    let elapsed_ms = now_unix_ms - cached_at_unix_ms;
    let ttl_ms = CLAUDE_CATALOG_CACHE_TTL.as_millis() as u64;
    (elapsed_ms < ttl_ms).then(|| Duration::from_millis(ttl_ms - elapsed_ms))
}

fn persist_json(path: &Path, payload: &[u8]) {
    if let Err(error) = crate::config::write_private_file(path, payload) {
        crate::logging::warn_with_fields(
            "daemon.provider.claude",
            "Could not persist Claude catalog cache entry",
            serde_json::json!({
                "path": path.display().to_string(),
                "error": error.to_string(),
            }),
        );
    }
}

/// Returns a cached live Claude native model catalog when the executable
/// revision, account config/credential stamps, and TTL match; otherwise runs
/// `probe` and caches any `Some(catalog)` result in memory and on disk.
/// Concurrent misses for the same account share one in-flight probe.
#[cfg(test)]
pub(super) fn load_or_probe_claude_catalog<F>(
    state_root: &Path,
    executable: &Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
    probe: F,
) -> Option<OpenCodeProviderCatalog>
where
    F: FnOnce() -> Option<OpenCodeProviderCatalog>,
{
    load_or_probe_claude_catalog_with_max_age(
        state_root,
        executable,
        owner_user_id,
        account_profile,
        environment,
        None,
        probe,
    )
}

pub(super) fn load_or_probe_claude_catalog_with_max_age<F>(
    state_root: &Path,
    executable: &Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
    max_age: Option<Duration>,
    probe: F,
) -> Option<OpenCodeProviderCatalog>
where
    F: FnOnce() -> Option<OpenCodeProviderCatalog>,
{
    let Some(fingerprint) =
        build_fingerprint(executable, owner_user_id, account_profile, environment)
    else {
        return probe();
    };
    let mem_key = (
        state_root.to_path_buf(),
        owner_user_id.to_string(),
        account_profile.to_string(),
    );
    let profile_key = (owner_user_id.to_string(), account_profile.to_string());
    let path = disk_path(state_root, owner_user_id, account_profile);

    {
        let state = lock_cache();
        if let Some(entry) = state.catalog.get(&mem_key) {
            if memory_entry_fresh(entry, &fingerprint, max_age) {
                return Some(entry.catalog.clone());
            }
        }
    }

    let flight_lock = catalog_flight_lock(&mem_key);
    let _flight = flight_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Recompute under the flight lock so waiters arriving after the leader mutated a
    // watched file compare against post-probe stamps and share the cached result.
    let fingerprint = build_fingerprint(executable, owner_user_id, account_profile, environment)
        .unwrap_or(fingerprint);

    let start_generation = {
        let state = lock_cache();
        if let Some(entry) = state.catalog.get(&mem_key) {
            if memory_entry_fresh(entry, &fingerprint, max_age) {
                return Some(entry.catalog.clone());
            }
        }
        state
            .profile_generation
            .get(&profile_key)
            .copied()
            .unwrap_or(0)
    };

    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(disk_entry) = serde_json::from_slice::<DiskCatalogEntry>(&bytes) {
            let now_ms = crate::session::unix_epoch_ms();
            let mut state = lock_cache();
            let floor = state.invalidated_at_unix_ms.get(&profile_key).copied();
            if disk_entry.schema_version == CACHE_SCHEMA_VERSION
                && disk_entry.fingerprint == fingerprint
                && !disk_entry.catalog.all.is_empty()
                && disk_entry_within_max_age(disk_entry.cached_at_unix_ms, now_ms, max_age)
            {
                if let Some(remaining) =
                    remaining_disk_ttl(disk_entry.cached_at_unix_ms, now_ms, floor)
                {
                    let elapsed =
                        Duration::from_millis(now_ms.saturating_sub(disk_entry.cached_at_unix_ms));
                    let now = Instant::now();
                    state
                        .known_disk_paths
                        .entry(profile_key)
                        .or_default()
                        .insert(path.clone());
                    state.catalog.insert(
                        mem_key,
                        MemoryCatalogEntry {
                            fetched_at: now,
                            initial_age: elapsed,
                            expires_at: now + remaining,
                            fingerprint,
                            catalog: disk_entry.catalog.clone(),
                            disk_path: path,
                        },
                    );
                    return Some(disk_entry.catalog);
                }
            }
        }
    }

    let catalog = probe()?;
    if !catalog.all.is_empty() {
        let post_fingerprint =
            build_fingerprint(executable, owner_user_id, account_profile, environment)
                .unwrap_or(fingerprint);
        let mut state = lock_cache();
        let current_generation = state
            .profile_generation
            .get(&profile_key)
            .copied()
            .unwrap_or(0);
        if current_generation == start_generation {
            let now_ms = crate::session::unix_epoch_ms();
            let disk_entry = DiskCatalogEntry {
                schema_version: CACHE_SCHEMA_VERSION,
                cached_at_unix_ms: now_ms,
                fingerprint: post_fingerprint.clone(),
                catalog: catalog.clone(),
            };
            if let Ok(payload) = serde_json::to_vec(&disk_entry) {
                persist_json(&path, &payload);
            }
            let now = Instant::now();
            state
                .known_disk_paths
                .entry(profile_key)
                .or_default()
                .insert(path.clone());
            state.catalog.insert(
                mem_key,
                MemoryCatalogEntry {
                    fetched_at: now,
                    initial_age: Duration::ZERO,
                    expires_at: now + CLAUDE_CATALOG_CACHE_TTL,
                    fingerprint: post_fingerprint,
                    catalog: catalog.clone(),
                    disk_path: path,
                },
            );
        }
    }
    Some(catalog)
}

/// Reads a stored Claude catalog from memory or disk without ever spawning the CLI.
/// Returns `Some((catalog, true))` when fresh and fingerprint-matched, or
/// `Some((catalog, false))` when an older non-invalidated stored list exists.
pub(super) fn load_stored_claude_catalog(
    state_root: &Path,
    executable: &Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Option<(OpenCodeProviderCatalog, bool)> {
    let fingerprint = build_fingerprint(executable, owner_user_id, account_profile, environment)?;
    let mem_key = (
        state_root.to_path_buf(),
        owner_user_id.to_string(),
        account_profile.to_string(),
    );
    let profile_key = (owner_user_id.to_string(), account_profile.to_string());
    let path = disk_path(state_root, owner_user_id, account_profile);

    {
        let state = lock_cache();
        if let Some(entry) = state.catalog.get(&mem_key) {
            if memory_entry_fresh(entry, &fingerprint, None) {
                return Some((entry.catalog.clone(), true));
            }
            if entry.fingerprint.env_paths == fingerprint.env_paths && !entry.catalog.all.is_empty()
            {
                return Some((entry.catalog.clone(), false));
            }
        }
    }

    let bytes = std::fs::read(&path).ok()?;
    let disk_entry = serde_json::from_slice::<DiskCatalogEntry>(&bytes).ok()?;
    if disk_entry.schema_version != CACHE_SCHEMA_VERSION
        || disk_entry.catalog.all.is_empty()
        || disk_entry.fingerprint.owner_user_id != owner_user_id
        || disk_entry.fingerprint.account_profile != account_profile
        || disk_entry.fingerprint.env_paths != fingerprint.env_paths
    {
        return None;
    }
    let now_ms = crate::session::unix_epoch_ms();
    let mut state = lock_cache();
    let floor = state.invalidated_at_unix_ms.get(&profile_key).copied();
    if floor.is_some_and(|f| disk_entry.cached_at_unix_ms <= f) {
        return None;
    }
    if disk_entry.fingerprint == fingerprint {
        if let Some(remaining) = remaining_disk_ttl(disk_entry.cached_at_unix_ms, now_ms, floor) {
            let elapsed =
                Duration::from_millis(now_ms.saturating_sub(disk_entry.cached_at_unix_ms));
            let now = Instant::now();
            state
                .known_disk_paths
                .entry(profile_key)
                .or_default()
                .insert(path.clone());
            state.catalog.insert(
                mem_key,
                MemoryCatalogEntry {
                    fetched_at: now,
                    initial_age: elapsed,
                    expires_at: now + remaining,
                    fingerprint,
                    catalog: disk_entry.catalog.clone(),
                    disk_path: path,
                },
            );
            return Some((disk_entry.catalog, true));
        }
    }
    Some((disk_entry.catalog, false))
}

pub(crate) fn invalidate_claude_account_catalog(owner_user_id: &str, account_profile: &str) {
    let profile_key = (owner_user_id.to_string(), account_profile.to_string());
    let now_ms = crate::session::unix_epoch_ms();
    let paths_to_remove: Vec<PathBuf> = {
        let mut state = lock_cache();
        let next_generation = state
            .profile_generation
            .get(&profile_key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        state
            .profile_generation
            .insert(profile_key.clone(), next_generation);
        state
            .invalidated_at_unix_ms
            .insert(profile_key.clone(), now_ms);
        let mut paths = state
            .known_disk_paths
            .remove(&profile_key)
            .unwrap_or_default();
        state.catalog.retain(|(_, owner, profile), entry| {
            if owner == owner_user_id && profile == account_profile {
                paths.insert(entry.disk_path.clone());
                false
            } else {
                true
            }
        });
        paths.into_iter().collect()
    };
    for path in paths_to_remove {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fake_bin(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn clear_memory_for_root(state_root: &Path) {
        let mut state = lock_cache();
        state.catalog.retain(|(root, _, _), _| root != state_root);
    }

    #[test]
    fn claude_catalog_cache_avoids_repeat_probes_hydrates_from_disk_and_invalidates() {
        let temp = crate::test_support::TestTempDir::new("claude-catalog-cache");
        let state_root = temp.path().join("state");
        let config_dir = temp.path().join("claude-profile");
        std::fs::create_dir_all(&config_dir).unwrap();
        let settings_path = config_dir.join("settings.json");
        std::fs::write(&settings_path, r#"{"model":"sonnet"}"#).unwrap();
        let bin = fake_bin(temp.path(), "claude", "#!/bin/sh\necho 2.1.296\n");

        let mut env = BTreeMap::new();
        env.insert("CLAUDE_CONFIG_DIR".into(), config_dir.display().to_string());
        env.insert("HOME".into(), temp.path().display().to_string());

        let probes = AtomicUsize::new(0);
        let run = |default_model: &str| {
            load_or_probe_claude_catalog(&state_root, &bin, "owner-c1", "default", &env, || {
                probes.fetch_add(1, Ordering::SeqCst);
                let mut catalog = super::super::claude_provider_catalog();
                for value in catalog.default.values_mut() {
                    *value = default_model.to_string();
                }
                Some(catalog)
            })
            .unwrap()
        };

        // 1. Cold miss probes once.
        let first = run("claude-sonnet-5-5");
        assert_eq!(probes.load(Ordering::SeqCst), 1);
        assert_eq!(first.default["claude-p"], "claude-sonnet-5-5");

        // 2. Warm memory hit performs 0 probes.
        let second = run("claude-should-not-probe");
        assert_eq!(probes.load(Ordering::SeqCst), 1);
        assert_eq!(second.default["claude-p"], "claude-sonnet-5-5");

        // 3. Restart (memory cleared) hydrates from 0600 disk cache with 0 probes.
        clear_memory_for_root(&state_root);
        let from_disk = run("claude-should-not-probe");
        assert_eq!(probes.load(Ordering::SeqCst), 1);
        assert_eq!(from_disk.default["claude-p"], "claude-sonnet-5-5");

        // 4. Editing settings.json invalidates both memory and disk caches.
        std::fs::write(&settings_path, r#"{"model":"opus","extra":true}"#).unwrap();
        let after_settings = run("claude-opus-5-5");
        assert_eq!(probes.load(Ordering::SeqCst), 2);
        assert_eq!(after_settings.default["claude-p"], "claude-opus-5-5");

        // 5. Explicit invalidation removes cached entries and forces re-probe.
        invalidate_claude_account_catalog("owner-c1", "default");
        let after_invalidate = run("claude-haiku-5-5");
        assert_eq!(probes.load(Ordering::SeqCst), 3);
        assert_eq!(after_invalidate.default["claude-p"], "claude-haiku-5-5");

        // 6. In-flight invalidation during probe skips writing stale result.
        invalidate_claude_account_catalog("owner-c1", "default");
        let stale =
            load_or_probe_claude_catalog(&state_root, &bin, "owner-c1", "default", &env, || {
                invalidate_claude_account_catalog("owner-c1", "default");
                let mut catalog = super::super::claude_provider_catalog();
                for value in catalog.default.values_mut() {
                    *value = "claude-stale".to_string();
                }
                Some(catalog)
            })
            .unwrap();
        assert_eq!(stale.default["claude-p"], "claude-stale");
        let fresh = run("claude-fresh");
        assert_eq!(probes.load(Ordering::SeqCst), 4);
        assert_eq!(fresh.default["claude-p"], "claude-fresh");

        // 7. Remaining TTL is preserved rather than reset on near-expiry disk entries.
        let ttl_ms = CLAUDE_CATALOG_CACHE_TTL.as_millis() as u64;
        let now_ms = crate::session::unix_epoch_ms();
        let remaining = remaining_disk_ttl(now_ms.saturating_sub(ttl_ms - 1_500), now_ms, None)
            .expect("entry with 1.5s left should still be fresh");
        assert!(remaining <= Duration::from_millis(1_500));
        assert!(remaining_disk_ttl(now_ms.saturating_sub(ttl_ms), now_ms, None).is_none());
    }

    #[test]
    fn claude_provider_catalog_cached_spawns_cli_once_and_reuses_cache() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let prev_bin = std::env::var_os("CHARIOX_CLAUDE_BIN");
        let temp = crate::test_support::TestTempDir::new("claude-catalog-spawn-count");
        let state_root = temp.path().join("state");
        let config_dir = temp.path().join("profile");
        std::fs::create_dir_all(&config_dir).unwrap();
        let spawn_log = config_dir.join("spawns.log");
        let stub = fake_bin(
            temp.path(),
            "claude",
            &format!(
                "#!/bin/sh\necho spawn >> '{}'\ncat >/dev/null\nprintf '%s\\n' '{{\"type\":\"control_response\",\"response\":{{\"request_id\":\"chariox-catalog\",\"subtype\":\"success\",\"response\":{{\"models\":[{{\"value\":\"default\",\"resolvedModel\":\"claude-sonnet-5-5\",\"displayName\":\"Default\"}},{{\"value\":\"sonnet\",\"resolvedModel\":\"claude-sonnet-5-5\",\"displayName\":\"Sonnet 5.5\",\"supportedEffortLevels\":[\"medium\",\"high\"]}}]}}}}}}'\n",
                spawn_log.display()
            ),
        );
        std::env::set_var("CHARIOX_CLAUDE_BIN", &stub);

        let mut env = BTreeMap::new();
        env.insert("CLAUDE_CONFIG_DIR".into(), config_dir.display().to_string());
        env.insert("HOME".into(), temp.path().display().to_string());

        let first =
            super::super::claude_provider_catalog_cached(&state_root, "owner-e2e", "default", &env);
        assert_eq!(first.default["claude-p"], "claude-sonnet-5-5");
        assert_eq!(
            std::fs::read_to_string(&spawn_log).unwrap().lines().count(),
            1,
            "cold miss should spawn claude -p once"
        );

        let second =
            super::super::claude_provider_catalog_cached(&state_root, "owner-e2e", "default", &env);
        assert_eq!(second.default["claude-p"], "claude-sonnet-5-5");
        assert_eq!(
            std::fs::read_to_string(&spawn_log).unwrap().lines().count(),
            1,
            "warm memory read must spawn claude -p 0 extra times"
        );

        clear_memory_for_root(&state_root);
        let third =
            super::super::claude_provider_catalog_cached(&state_root, "owner-e2e", "default", &env);
        assert_eq!(third.default["claude-p"], "claude-sonnet-5-5");
        assert_eq!(
            std::fs::read_to_string(&spawn_log).unwrap().lines().count(),
            1,
            "disk-hydrated read after restart must spawn claude -p 0 extra times"
        );

        match prev_bin {
            Some(v) => std::env::set_var("CHARIOX_CLAUDE_BIN", v),
            None => std::env::remove_var("CHARIOX_CLAUDE_BIN"),
        }
    }

    #[test]
    fn concurrent_claude_catalog_misses_share_one_probe() {
        use std::sync::Barrier;

        let temp = crate::test_support::TestTempDir::new("claude-catalog-single-flight");
        let state_root = temp.path().join("state");
        let config_dir = temp.path().join("claude-profile");
        std::fs::create_dir_all(&config_dir).unwrap();
        let bin = fake_bin(temp.path(), "claude", "#!/bin/sh\necho 2.1.296\n");
        let mut env = BTreeMap::new();
        env.insert("CLAUDE_CONFIG_DIR".into(), config_dir.display().to_string());
        env.insert("HOME".into(), temp.path().display().to_string());

        let probes = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let state_root = state_root.clone();
                let bin = bin.clone();
                let env = env.clone();
                let probes = Arc::clone(&probes);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    load_or_probe_claude_catalog(
                        &state_root,
                        &bin,
                        "owner-csf",
                        "default",
                        &env,
                        || {
                            probes.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(80));
                            Some(super::super::claude_provider_catalog())
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for handle in handles {
            assert!(!handle.join().unwrap().all.is_empty());
        }
        assert_eq!(
            probes.load(Ordering::SeqCst),
            1,
            "concurrent Claude catalog misses for one account must share one probe"
        );
    }

    #[test]
    fn claude_catalog_cache_ignores_mutable_claude_json_and_coalesces_probes_that_write_it() {
        use std::sync::Barrier;

        let temp = crate::test_support::TestTempDir::new("claude-catalog-mutable-state");
        let state_root = temp.path().join("state");
        let config_dir = temp.path().join("claude-profile");
        std::fs::create_dir_all(&config_dir).unwrap();
        let settings_path = config_dir.join("settings.json");
        std::fs::write(&settings_path, r#"{"model":"sonnet"}"#).unwrap();
        let dir_state = config_dir.join(".claude.json");
        let home_state = temp.path().join(".claude.json");
        std::fs::write(&dir_state, r#"{"numStartups":1}"#).unwrap();
        std::fs::write(&home_state, r#"{"numStartups":1}"#).unwrap();
        let bin = fake_bin(temp.path(), "claude", "#!/bin/sh\necho 2.1.296\n");

        let mut env = BTreeMap::new();
        env.insert("CLAUDE_CONFIG_DIR".into(), config_dir.display().to_string());
        env.insert("HOME".into(), temp.path().display().to_string());

        let probes = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(3));
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let state_root = state_root.clone();
                let bin = bin.clone();
                let env = env.clone();
                let probes = Arc::clone(&probes);
                let barrier = Arc::clone(&barrier);
                let dir_state = dir_state.clone();
                let home_state = home_state.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    load_or_probe_claude_catalog(
                        &state_root,
                        &bin,
                        "owner-r2362-claude",
                        "default",
                        &env,
                        || {
                            let n = probes.fetch_add(1, Ordering::SeqCst) + 1;
                            // Real `claude -p` rewrites `.claude.json` during every startup.
                            std::fs::write(
                                &dir_state,
                                format!(r#"{{"numStartups":{},"extra":"run-{n}"}}"#, n + 1),
                            )
                            .unwrap();
                            std::fs::write(
                                &home_state,
                                format!(r#"{{"numStartups":{},"extra":"run-{n}"}}"#, n + 1),
                            )
                            .unwrap();
                            std::thread::sleep(Duration::from_millis(60));
                            Some(super::super::claude_provider_catalog())
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for handle in handles {
            assert!(!handle.join().unwrap().all.is_empty());
        }
        assert_eq!(
            probes.load(Ordering::SeqCst),
            1,
            "concurrent probes that mutate .claude.json must share 1 probe"
        );

        // Sequential call after `.claude.json` changed during probe (and again on an agent turn).
        std::fs::write(
            &dir_state,
            r#"{"numStartups":99,"lastTurn":"agent-turn-1"}"#,
        )
        .unwrap();
        std::fs::write(
            &home_state,
            r#"{"numStartups":99,"lastTurn":"agent-turn-1"}"#,
        )
        .unwrap();
        let after_turn = load_or_probe_claude_catalog(
            &state_root,
            &bin,
            "owner-r2362-claude",
            "default",
            &env,
            || {
                probes.fetch_add(1, Ordering::SeqCst);
                Some(super::super::claude_provider_catalog())
            },
        )
        .unwrap();
        assert!(!after_turn.all.is_empty());
        assert_eq!(
            probes.load(Ordering::SeqCst),
            1,
            "mutating .claude.json must not invalidate memory cache"
        );

        // Kernel restart (memory cleared): disk cache must still hit after `.claude.json` changes.
        clear_memory_for_root(&state_root);
        let from_disk = load_or_probe_claude_catalog(
            &state_root,
            &bin,
            "owner-r2362-claude",
            "default",
            &env,
            || {
                probes.fetch_add(1, Ordering::SeqCst);
                Some(super::super::claude_provider_catalog())
            },
        )
        .unwrap();
        assert!(!from_disk.all.is_empty());
        assert_eq!(
            probes.load(Ordering::SeqCst),
            1,
            "mutating .claude.json must not invalidate disk cache across restart"
        );

        // Editing real config (`settings.json`) still invalidates and triggers a fresh probe.
        std::fs::write(&settings_path, r#"{"model":"opus","updated":true}"#).unwrap();
        let _ = load_or_probe_claude_catalog(
            &state_root,
            &bin,
            "owner-r2362-claude",
            "default",
            &env,
            || {
                probes.fetch_add(1, Ordering::SeqCst);
                Some(super::super::claude_provider_catalog())
            },
        )
        .unwrap();
        assert_eq!(
            probes.load(Ordering::SeqCst),
            2,
            "editing settings.json must still invalidate the Claude catalog cache"
        );
    }
}
