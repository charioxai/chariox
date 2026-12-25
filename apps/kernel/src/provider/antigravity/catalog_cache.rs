//! In-memory and on-disk cache for Antigravity's live ACP model catalog.
//!
//! Probing `agy acp` (`initialize` + `session/new`) spawns a full Antigravity
//! process on every miss. Caching authenticated probe results in memory and on
//! disk (`0600` under `private_runtime_state_root()/cache/antigravity-catalog/`)
//! with a 6-hour TTL avoids cold-spawning `agy acp` on every 5-minute merged
//! catalog refresh and across kernel restarts. Any executable upgrade, profile
//! config/token stamp change, explicit invalidation, or TTL expiry forces a
//! fresh probe.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::provider::OpenCodeProviderCatalog;

use super::{ANTIGRAVITY_APP_DATA_DIR_NAME, ANTIGRAVITY_GEMINI_DIR_ENV};

const ANTIGRAVITY_CATALOG_CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
const CACHE_SCHEMA_VERSION: u32 = 1;
const CATALOG_CACHE_DIR: &str = "cache/antigravity-catalog";

const FINGERPRINT_PATH_ENV_VARS: &[&str] = &[
    ANTIGRAVITY_GEMINI_DIR_ENV,
    "GEMINI_HOME",
    "HOME",
    "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
    "CHARIOX_MANAGED_PROVIDER_ISOLATION",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    modified_unix_ns: Option<u128>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AntigravityCatalogFingerprint {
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
    fingerprint: AntigravityCatalogFingerprint,
    catalog: OpenCodeProviderCatalog,
}

#[derive(Clone)]
struct MemoryCatalogEntry {
    fetched_at: Instant,
    initial_age: Duration,
    expires_at: Instant,
    fingerprint: AntigravityCatalogFingerprint,
    catalog: OpenCodeProviderCatalog,
    disk_path: PathBuf,
}

#[derive(Default)]
struct AntigravityCatalogCacheState {
    catalog: BTreeMap<(PathBuf, String, String), MemoryCatalogEntry>,
    profile_generation: BTreeMap<(String, String), u64>,
    invalidated_at_unix_ms: BTreeMap<(String, String), u64>,
    known_disk_paths: BTreeMap<(String, String), BTreeSet<PathBuf>>,
    in_flight: BTreeMap<(PathBuf, String, String), Weak<Mutex<()>>>,
}

static ANTIGRAVITY_CATALOG_CACHE: OnceLock<Mutex<AntigravityCatalogCacheState>> = OnceLock::new();

fn lock_cache() -> std::sync::MutexGuard<'static, AntigravityCatalogCacheState> {
    ANTIGRAVITY_CATALOG_CACHE
        .get_or_init(|| Mutex::new(AntigravityCatalogCacheState::default()))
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
    fingerprint: &AntigravityCatalogFingerprint,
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

fn insert_gemini_dir_watches(
    watched_files: &mut BTreeMap<String, PathBuf>,
    prefix: &str,
    gemini_dir: &Path,
) {
    let app_data_dir = gemini_dir.join(ANTIGRAVITY_APP_DATA_DIR_NAME);
    watched_files.insert(
        format!("{prefix}_oauth_token"),
        app_data_dir.join("antigravity-oauth-token"),
    );
    watched_files.insert(
        format!("{prefix}_acp_auth_state"),
        app_data_dir.join("cache/acp-auth-state.json"),
    );
    watched_files.insert(
        format!("{prefix}_settings"),
        gemini_dir.join("settings.json"),
    );
    watched_files.insert(
        format!("{prefix}_google_accounts"),
        gemini_dir.join("google_accounts.json"),
    );
}

fn build_fingerprint(
    executable: &Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Option<AntigravityCatalogFingerprint> {
    let executable_revision = crate::provider::provider_executable_revision(executable)?;

    let mut env_paths = BTreeMap::new();
    for key in FINGERPRINT_PATH_ENV_VARS {
        if let Some(value) = effective_env(environment, key) {
            env_paths.insert((*key).to_string(), value);
        }
    }

    let mut watched_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    if let Some(gemini_dir) = env_paths.get(ANTIGRAVITY_GEMINI_DIR_ENV).map(PathBuf::from) {
        insert_gemini_dir_watches(&mut watched_files, "profile", &gemini_dir);
    }
    if let Some(gemini_home) = env_paths.get("GEMINI_HOME").map(PathBuf::from) {
        insert_gemini_dir_watches(&mut watched_files, "gemini_home", &gemini_home);
    }
    if let Some(home) = env_paths.get("HOME").map(PathBuf::from) {
        insert_gemini_dir_watches(&mut watched_files, "home_default", &home.join(".gemini"));
    }

    let file_stamps = watched_files
        .into_iter()
        .map(|(label, path)| (label, file_stamp(&path)))
        .collect();

    Some(AntigravityCatalogFingerprint {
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
    let ttl_ms = ANTIGRAVITY_CATALOG_CACHE_TTL.as_millis() as u64;
    (elapsed_ms < ttl_ms).then(|| Duration::from_millis(ttl_ms - elapsed_ms))
}

fn persist_json(path: &Path, payload: &[u8]) {
    if let Err(error) = crate::config::write_private_file(path, payload) {
        crate::logging::warn_with_fields(
            "daemon.provider.antigravity",
            "Could not persist Antigravity catalog cache entry",
            serde_json::json!({
                "path": path.display().to_string(),
                "error": error.to_string(),
            }),
        );
    }
}

fn is_cacheable_catalog(catalog: &OpenCodeProviderCatalog) -> bool {
    !catalog.connected.is_empty()
        && catalog
            .all
            .iter()
            .any(|provider| !provider.models.is_empty())
}

/// Returns a cached live Antigravity model catalog when the executable
/// revision, account config/token stamps, and TTL match; otherwise runs
/// `probe` and caches any authenticated `Some(catalog)` result in memory and
/// on disk. Concurrent misses for the same account share one in-flight probe.
#[cfg(test)]
pub(super) fn load_or_probe_antigravity_catalog<F>(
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
    load_or_probe_antigravity_catalog_with_max_age(
        state_root,
        executable,
        owner_user_id,
        account_profile,
        environment,
        None,
        probe,
    )
}

pub(super) fn load_or_probe_antigravity_catalog_with_max_age<F>(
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

    // Recompute under the flight lock so waiters arriving after the leader mutated
    // `cache/acp-auth-state.json` compare against post-probe stamps and hit cache.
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
                && is_cacheable_catalog(&disk_entry.catalog)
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
    if is_cacheable_catalog(&catalog) {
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
                    expires_at: now + ANTIGRAVITY_CATALOG_CACHE_TTL,
                    fingerprint: post_fingerprint,
                    catalog: catalog.clone(),
                    disk_path: path,
                },
            );
        }
    }
    Some(catalog)
}

/// Reads a stored Antigravity catalog from memory or disk without ever spawning `agy`.
/// Returns `Some((catalog, true))` when fresh and fingerprint-matched, or
/// `Some((catalog, false))` when an older non-invalidated stored list exists.
pub(super) fn load_stored_antigravity_catalog(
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
            if entry.fingerprint.env_paths == fingerprint.env_paths
                && is_cacheable_catalog(&entry.catalog)
            {
                return Some((entry.catalog.clone(), false));
            }
        }
    }

    let bytes = std::fs::read(&path).ok()?;
    let disk_entry = serde_json::from_slice::<DiskCatalogEntry>(&bytes).ok()?;
    if disk_entry.schema_version != CACHE_SCHEMA_VERSION
        || !is_cacheable_catalog(&disk_entry.catalog)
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

pub(super) fn invalidate_profile_disk_and_memory(owner_user_id: &str, account_profile: &str) {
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

pub(super) fn clear_memory_cache() {
    let mut state = lock_cache();
    state.catalog.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::provider::{OpenCodeProviderInfo, OpenCodeProviderModel};
    use crate::test_support::TestTempDir;

    fn sample_catalog(model_id: &str, connected: bool) -> OpenCodeProviderCatalog {
        let mut models = BTreeMap::new();
        models.insert(
            model_id.to_string(),
            OpenCodeProviderModel {
                id: model_id.to_string(),
                name: model_id.to_string(),
                status: "active".to_string(),
                limit: None,
                variants: BTreeMap::new(),
                aliases: Vec::new(),
                service_tiers: Vec::new(),
                default_service_tier: None,
            },
        );
        OpenCodeProviderCatalog {
            all: vec![OpenCodeProviderInfo {
                id: "antigravity".to_string(),
                name: "Antigravity".to_string(),
                remote_machine_aliases: Vec::new(),
                models,
            }],
            default: BTreeMap::from([("antigravity".to_string(), model_id.to_string())]),
            connected: if connected {
                vec!["antigravity".to_string()]
            } else {
                Vec::new()
            },
        }
    }

    #[test]
    fn reuses_memory_and_disk_cache_until_token_or_binary_changes() {
        let temp = TestTempDir::new("antigravity-catalog-cache");
        let state_root = temp.path().join("state");
        let gemini_dir = temp.path().join("gemini");
        let app_data = gemini_dir.join(ANTIGRAVITY_APP_DATA_DIR_NAME);
        std::fs::create_dir_all(&app_data).unwrap();
        let token_path = app_data.join("antigravity-oauth-token");
        std::fs::write(&token_path, "token-v1").unwrap();
        let fake_bin = temp.path().join("agy");
        std::fs::write(&fake_bin, "#!/bin/sh\n").unwrap();

        let env = BTreeMap::from([
            (
                ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
                gemini_dir.display().to_string(),
            ),
            ("HOME".to_string(), temp.path().display().to_string()),
        ]);

        let calls = AtomicUsize::new(0);
        let first = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-1",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("gemini-4-carbon", true))
            },
        )
        .expect("first probe should return catalog");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(first.connected, vec!["antigravity"]);

        // Second call hits memory cache without re-probing.
        let second = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-1",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("unexpected", true))
            },
        )
        .expect("second call should hit memory cache");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            second.default.get("antigravity").map(String::as_str),
            Some("gemini-4-carbon")
        );

        // Clear memory cache to simulate kernel restart: must hydrate from disk.
        clear_memory_cache();
        let hydrated = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-1",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("unexpected-after-restart", true))
            },
        )
        .expect("cold memory should hydrate from disk cache");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            hydrated.default.get("antigravity").map(String::as_str),
            Some("gemini-4-carbon")
        );

        // Changing the OAuth token file stamp invalidates the cache.
        std::fs::write(&token_path, "token-v2-longer").unwrap();
        let refreshed = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-1",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("gemini-4-neon", true))
            },
        )
        .expect("token change should trigger fresh probe");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            refreshed.default.get("antigravity").map(String::as_str),
            Some("gemini-4-neon")
        );

        // Explicit invalidation clears both memory and disk.
        invalidate_profile_disk_and_memory("owner-ag-1", "default");
        let after_invalidation = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-1",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("gemini-4-pro", true))
            },
        )
        .expect("invalidation should trigger fresh probe");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            after_invalidation
                .default
                .get("antigravity")
                .map(String::as_str),
            Some("gemini-4-pro")
        );
        invalidate_profile_disk_and_memory("owner-ag-1", "default");
    }

    #[test]
    fn never_caches_unauthenticated_catalog_and_fences_in_flight_invalidation() {
        let temp = TestTempDir::new("antigravity-catalog-fence");
        let state_root = temp.path().join("state");
        let fake_bin = temp.path().join("agy");
        std::fs::write(&fake_bin, "#!/bin/sh\n").unwrap();
        let env = BTreeMap::from([("HOME".to_string(), temp.path().display().to_string())]);

        let calls = AtomicUsize::new(0);
        let unauth = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-2",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("gemini-4-carbon", false))
            },
        )
        .expect("unauthenticated catalog still returned");
        assert!(unauth.connected.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Connected-but-empty-models catalog must also never be cached.
        let mut empty_models = sample_catalog("gemini-4-carbon", true);
        empty_models.all[0].models.clear();
        let empty_result = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-2",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(empty_models)
            },
        )
        .expect("empty-models catalog still returned");
        assert!(empty_result.all[0].models.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Next call must probe again since neither unauthenticated nor empty-models results are cached.
        let fenced = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-2",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                // Invalidate while probe is in flight; stale result must not be persisted.
                invalidate_profile_disk_and_memory("owner-ag-2", "default");
                Some(sample_catalog("stale-model", true))
            },
        )
        .expect("in-flight probe returns its result to caller");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            fenced.default.get("antigravity").map(String::as_str),
            Some("stale-model")
        );

        // Next call must re-probe because the fenced result was not cached.
        let fresh = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-ag-2",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("fresh-model", true))
            },
        )
        .expect("post-fence call should re-probe");
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        assert_eq!(
            fresh.default.get("antigravity").map(String::as_str),
            Some("fresh-model")
        );
        invalidate_profile_disk_and_memory("owner-ag-2", "default");
    }

    #[test]
    fn disk_hydration_preserves_remaining_ttl_and_respects_invalidation_floor() {
        let ttl_ms = ANTIGRAVITY_CATALOG_CACHE_TTL.as_millis() as u64;
        assert_eq!(
            remaining_disk_ttl(1000, 1000 + 500, None),
            Some(Duration::from_millis(ttl_ms - 500))
        );
        assert_eq!(remaining_disk_ttl(1000, 1000 + ttl_ms, None), None);
        assert_eq!(remaining_disk_ttl(2000, 1000, None), None);
        assert_eq!(remaining_disk_ttl(1000, 1500, Some(1000)), None);
        assert_eq!(
            remaining_disk_ttl(1001, 1500, Some(1000)),
            Some(Duration::from_millis(ttl_ms - 499))
        );
    }

    #[test]
    fn concurrent_antigravity_catalog_misses_share_one_probe() {
        use std::sync::Barrier;

        let temp = TestTempDir::new("antigravity-catalog-single-flight");
        let state_root = temp.path().join("state");
        let gemini_dir = temp.path().join("gemini");
        std::fs::create_dir_all(gemini_dir.join(ANTIGRAVITY_APP_DATA_DIR_NAME)).unwrap();
        let fake_bin = temp.path().join("agy");
        std::fs::write(&fake_bin, "#!/bin/sh\n").unwrap();
        let env = BTreeMap::from([
            (
                ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
                gemini_dir.display().to_string(),
            ),
            ("HOME".to_string(), temp.path().display().to_string()),
        ]);

        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let state_root = state_root.clone();
                let fake_bin = fake_bin.clone();
                let env = env.clone();
                let calls = Arc::clone(&calls);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    load_or_probe_antigravity_catalog(
                        &state_root,
                        &fake_bin,
                        "owner-agsf",
                        "default",
                        &env,
                        || {
                            calls.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(80));
                            Some(sample_catalog("gemini-4-carbon", true))
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for handle in handles {
            assert_eq!(
                handle
                    .join()
                    .unwrap()
                    .default
                    .get("antigravity")
                    .map(String::as_str),
                Some("gemini-4-carbon")
            );
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "concurrent Antigravity catalog misses for one account must share one probe"
        );
        invalidate_profile_disk_and_memory("owner-agsf", "default");
    }

    #[test]
    fn antigravity_catalog_cache_recomputes_fingerprint_after_probe_mutates_auth_state() {
        use std::sync::Barrier;

        let temp = TestTempDir::new("antigravity-catalog-post-probe-fp");
        let state_root = temp.path().join("state");
        let gemini_dir = temp.path().join("gemini");
        let cache_dir = gemini_dir.join(ANTIGRAVITY_APP_DATA_DIR_NAME).join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let auth_state_path = cache_dir.join("acp-auth-state.json");
        std::fs::write(&auth_state_path, r#"{"checked":1}"#).unwrap();
        let fake_bin = temp.path().join("agy");
        std::fs::write(&fake_bin, "#!/bin/sh\n").unwrap();
        let env = BTreeMap::from([
            (
                ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
                gemini_dir.display().to_string(),
            ),
            ("HOME".to_string(), temp.path().display().to_string()),
        ]);

        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(3));
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let state_root = state_root.clone();
                let fake_bin = fake_bin.clone();
                let env = env.clone();
                let calls = Arc::clone(&calls);
                let barrier = Arc::clone(&barrier);
                let auth_state_path = auth_state_path.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    load_or_probe_antigravity_catalog(
                        &state_root,
                        &fake_bin,
                        "owner-r2362-ag",
                        "default",
                        &env,
                        || {
                            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                            // Real `agy acp` updates `cache/acp-auth-state.json` during probe.
                            std::fs::write(
                                &auth_state_path,
                                format!(r#"{{"checked":{},"probe":"run-{n}"}}"#, n + 10),
                            )
                            .unwrap();
                            std::thread::sleep(Duration::from_millis(60));
                            Some(sample_catalog("gemini-4-carbon", true))
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for handle in handles {
            assert_eq!(
                handle
                    .join()
                    .unwrap()
                    .default
                    .get("antigravity")
                    .map(String::as_str),
                Some("gemini-4-carbon")
            );
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "concurrent Antigravity probes that mutate acp-auth-state.json must share 1 probe"
        );

        // Sequential call and disk hydration after memory clear must both hit the post-probe fingerprint.
        let second = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-r2362-ag",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("unexpected", true))
            },
        )
        .unwrap();
        assert_eq!(
            second.default.get("antigravity").map(String::as_str),
            Some("gemini-4-carbon")
        );
        clear_memory_cache();
        let from_disk = load_or_probe_antigravity_catalog(
            &state_root,
            &fake_bin,
            "owner-r2362-ag",
            "default",
            &env,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(sample_catalog("unexpected", true))
            },
        )
        .unwrap();
        assert_eq!(
            from_disk.default.get("antigravity").map(String::as_str),
            Some("gemini-4-carbon")
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "post-probe fingerprint must match memory and disk cache on subsequent reads"
        );
        invalidate_profile_disk_and_memory("owner-r2362-ag", "default");
    }
}
