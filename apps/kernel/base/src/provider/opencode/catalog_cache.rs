//! In-memory and on-disk cache for OpenCode's model catalog and installed-skills
//! inventory (Row 1362).
//!
//! Spawning `opencode serve` runs the Bun JIT + heap cold-start (seconds of
//! saturated CPU on ARM64 phones). Normal client reloads, background catalog
//! refreshes, and Skills opens with no active OpenCode agent hit this cache
//! instead of cold-spawning `opencode serve`. Any executable upgrade, auth or
//! config file change, explicit profile invalidation, or TTL expiry forces a
//! fresh query.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::DaemonError;
use crate::provider::skill_inventory::NativeSkillCandidate;
use crate::provider::OpenCodeProviderCatalog;

const OPENCODE_CATALOG_CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
const CACHE_SCHEMA_VERSION: u32 = 1;
const CATALOG_CACHE_DIR: &str = "cache/opencode-catalog";
const SKILLS_CACHE_DIR: &str = "cache/opencode-skills";

const FINGERPRINT_PATH_ENV_VARS: &[&str] = &[
    "HOME",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "OPENCODE_CONFIG_DIR",
    "OPENCODE_CONFIG",
    "OPENCODE_DISABLE_CLAUDE_SKILLS",
    "OPENCODE_DISABLE_EXTERNAL_SKILLS",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    modified_unix_ns: Option<u128>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OpenCodeAccountFingerprint {
    owner_user_id: String,
    account_profile: String,
    executable_revision: String,
    env_paths: BTreeMap<String, String>,
    config_content_digest: Option<String>,
    file_stamps: BTreeMap<String, Option<FileStamp>>,
    /// The list was read without the person's own plugins.
    install_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskCatalogEntry {
    schema_version: u32,
    cached_at_unix_ms: u64,
    fingerprint: OpenCodeAccountFingerprint,
    catalog: OpenCodeProviderCatalog,
}

#[derive(Clone)]
struct MemoryCatalogEntry {
    fetched_at: Instant,
    initial_age: Duration,
    #[cfg(any(test, feature = "test-support"))]
    aged_by: Duration,
    expires_at: Instant,
    fingerprint: OpenCodeAccountFingerprint,
    catalog: OpenCodeProviderCatalog,
    disk_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedOpenCodeSkills {
    pub provider_version: String,
    pub candidates: Vec<NativeSkillCandidate>,
    pub physical_digests: BTreeMap<String, String>,
    pub on_disk_entries: Vec<(String, PathBuf)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskSkillsEntry {
    schema_version: u32,
    cached_at_unix_ms: u64,
    fingerprint: OpenCodeAccountFingerprint,
    skills: CachedOpenCodeSkills,
}

#[derive(Clone)]
struct MemorySkillsEntry {
    expires_at: Instant,
    fingerprint: OpenCodeAccountFingerprint,
    skills: CachedOpenCodeSkills,
    disk_path: PathBuf,
}

#[derive(Default)]
struct OpenCodeCacheState {
    catalog: BTreeMap<(PathBuf, String, String), MemoryCatalogEntry>,
    skills: BTreeMap<(PathBuf, String, String, String), MemorySkillsEntry>,
    /// Monotonic generation counter per `(owner_user_id, account_profile)` incremented on
    /// invalidation so an in-flight fetch started before invalidation cannot write stale
    /// data back into memory or disk.
    profile_generation: BTreeMap<(String, String), u64>,
    /// Floor timestamp per `(owner_user_id, account_profile)` set on explicit
    /// invalidation so a disk entry written at or before invalidation is never
    /// served even if another cache root was not yet loaded into memory.
    invalidated_at_unix_ms: BTreeMap<(String, String), u64>,
    known_disk_paths: BTreeMap<(String, String), BTreeSet<PathBuf>>,
    in_flight: BTreeMap<(PathBuf, String, String), Weak<Mutex<()>>>,
}

static OPENCODE_CACHE: OnceLock<Mutex<OpenCodeCacheState>> = OnceLock::new();

fn cache_state() -> &'static Mutex<OpenCodeCacheState> {
    OPENCODE_CACHE.get_or_init(|| Mutex::new(OpenCodeCacheState::default()))
}

fn lock_cache() -> std::sync::MutexGuard<'static, OpenCodeCacheState> {
    cache_state()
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
    fingerprint: &OpenCodeAccountFingerprint,
    max_age: Option<Duration>,
) -> bool {
    let mut age = entry.fetched_at.elapsed().saturating_add(entry.initial_age);
    let mut unexpired = Instant::now() < entry.expires_at;
    #[cfg(any(test, feature = "test-support"))]
    {
        age = age.saturating_add(entry.aged_by);
        unexpired = unexpired && age < OPENCODE_CATALOG_CACHE_TTL;
    }
    entry.fingerprint == *fingerprint && unexpired && max_age.is_none_or(|limit| age < limit)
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
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
    project_cwd: Option<&Path>,
) -> Option<OpenCodeAccountFingerprint> {
    let executable = super::resolve_opencode_executable().ok()?;
    let executable_revision = crate::provider::provider_executable_revision(&executable)?;

    let mut env_paths = BTreeMap::new();
    for key in FINGERPRINT_PATH_ENV_VARS {
        if let Some(value) = effective_env(environment, key) {
            env_paths.insert((*key).to_string(), value);
        }
    }
    let config_content_digest = effective_env(environment, "OPENCODE_CONFIG_CONTENT")
        .map(|value| format!("{:x}", Sha256::digest(value.as_bytes())));

    let home = env_paths.get("HOME").map(PathBuf::from);
    let xdg_data_home = env_paths
        .get("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
    let xdg_config_home = env_paths
        .get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    let xdg_cache_home = env_paths
        .get("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".cache")));

    let mut watched_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    if let Some(data_home) = xdg_data_home {
        watched_files.insert(
            "auth".into(),
            data_home.join(super::sign_ins::SIGN_INS_FILE),
        );
    }
    if let Some(config_home) = xdg_config_home {
        watched_files.insert(
            "xdg_config_json".into(),
            config_home.join("opencode/opencode.json"),
        );
        watched_files.insert(
            "xdg_config_jsonc".into(),
            config_home.join("opencode/opencode.jsonc"),
        );
        watched_files.insert(
            "xdg_config_legacy_json".into(),
            config_home.join("opencode/config.json"),
        );
    }
    if let Some(config_dir) = env_paths.get("OPENCODE_CONFIG_DIR").map(PathBuf::from) {
        watched_files.insert("dir_config_json".into(), config_dir.join("opencode.json"));
        watched_files.insert("dir_config_jsonc".into(), config_dir.join("opencode.jsonc"));
        watched_files.insert(
            "dir_config_legacy_json".into(),
            config_dir.join("config.json"),
        );
    }
    if let Some(config_file) = env_paths.get("OPENCODE_CONFIG").map(PathBuf::from) {
        watched_files.insert("explicit_config".into(), config_file);
    }
    if let Some(cache_home) = xdg_cache_home {
        watched_files.insert(
            "models_cache".into(),
            cache_home.join("opencode/models.json"),
        );
    }
    if let Some(cwd) = project_cwd {
        watched_files.insert("cwd_config_json".into(), cwd.join("opencode.json"));
        watched_files.insert("cwd_config_jsonc".into(), cwd.join("opencode.jsonc"));
        watched_files.insert(
            "cwd_dot_config_json".into(),
            cwd.join(".opencode/opencode.json"),
        );
        watched_files.insert(
            "cwd_dot_config_jsonc".into(),
            cwd.join(".opencode/opencode.jsonc"),
        );
    }

    let file_stamps = watched_files
        .into_iter()
        .map(|(label, path)| (label, file_stamp(&path)))
        .collect();

    Some(OpenCodeAccountFingerprint {
        owner_user_id: owner_user_id.to_string(),
        account_profile: account_profile.to_string(),
        executable_revision,
        env_paths,
        config_content_digest,
        file_stamps,
        install_pending: super::settings_folder::install_pending(environment, project_cwd),
    })
}

fn hash_filename(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update(b"\0");
    }
    format!("{:x}.json", hasher.finalize())
}

fn catalog_disk_path(state_root: &Path, owner_user_id: &str, account_profile: &str) -> PathBuf {
    state_root
        .join(CATALOG_CACHE_DIR)
        .join(hash_filename(&[owner_user_id, account_profile]))
}

fn skills_disk_path(
    state_root: &Path,
    owner_user_id: &str,
    account_profile: &str,
    execution_id: &str,
) -> PathBuf {
    state_root.join(SKILLS_CACHE_DIR).join(hash_filename(&[
        owner_user_id,
        account_profile,
        execution_id,
    ]))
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
    let ttl_ms = OPENCODE_CATALOG_CACHE_TTL.as_millis() as u64;
    (elapsed_ms < ttl_ms).then(|| Duration::from_millis(ttl_ms - elapsed_ms))
}

pub fn opencode_cache_profile_generation(owner_user_id: &str, account_profile: &str) -> u64 {
    let profile_key = (owner_user_id.to_string(), account_profile.to_string());
    let state = lock_cache();
    state
        .profile_generation
        .get(&profile_key)
        .copied()
        .unwrap_or(0)
}

fn persist_json(path: &Path, payload: &[u8]) {
    if let Err(error) = crate::config::write_private_file(path, payload) {
        crate::logging::warn_with_fields(
            "opencode.catalog",
            "Could not persist OpenCode catalog cache entry",
            serde_json::json!({
                "path": path.display().to_string(),
                "error": error.to_string(),
            }),
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn expire_opencode_catalog_cache_for_test(
    state_root: &Path,
    owner_user_id: &str,
    account_profile: &str,
) {
    age_opencode_catalog_cache_for_test(
        state_root,
        owner_user_id,
        account_profile,
        OPENCODE_CATALOG_CACHE_TTL + Duration::from_secs(60),
    );
}

#[cfg(any(test, feature = "test-support"))]
pub fn age_opencode_catalog_cache_for_test(
    state_root: &Path,
    owner_user_id: &str,
    account_profile: &str,
    age: Duration,
) {
    let mem_key = (
        state_root.to_path_buf(),
        owner_user_id.to_string(),
        account_profile.to_string(),
    );
    {
        let mut state = lock_cache();
        if let Some(entry) = state.catalog.get_mut(&mem_key) {
            entry.aged_by = entry.aged_by.saturating_add(age);
        }
    }
    let disk_path = catalog_disk_path(state_root, owner_user_id, account_profile);
    if let Ok(bytes) = std::fs::read(&disk_path) {
        if let Ok(mut entry) = serde_json::from_slice::<DiskCatalogEntry>(&bytes) {
            let now_ms = crate::session::unix_epoch_ms();
            let age_ms = age.as_millis().min(u128::from(u64::MAX)) as u64;
            entry.cached_at_unix_ms = now_ms.saturating_sub(age_ms).max(1);
            if let Ok(payload) = serde_json::to_vec(&entry) {
                let _ = crate::config::write_private_file(&disk_path, &payload);
            }
        }
    }
}

/// Returns the cached OpenCode model catalog when the executable revision,
/// account environment, auth/config file stamps, and TTL all match; otherwise
/// runs `fetch` and caches any non-empty successful catalog in memory and on disk.
/// Concurrent misses for the same account share one in-flight fetch.
/// When `max_age` is set, entries older than `max_age` are treated as stale so
/// an explicit model-picker open can renew the list once while keeping the
/// 24-hour TTL for silent reads.
pub fn load_or_fetch_opencode_catalog_with_max_age<F>(
    state_root: &Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
    max_age: Option<Duration>,
    fetch: F,
) -> Result<OpenCodeProviderCatalog, DaemonError>
where
    F: FnOnce() -> Result<OpenCodeProviderCatalog, DaemonError>,
{
    let Some(fingerprint) = build_fingerprint(owner_user_id, account_profile, environment, None)
    else {
        return fetch();
    };
    let mem_key = (
        state_root.to_path_buf(),
        owner_user_id.to_string(),
        account_profile.to_string(),
    );
    let profile_key = (owner_user_id.to_string(), account_profile.to_string());
    let disk_path = catalog_disk_path(state_root, owner_user_id, account_profile);

    {
        let state = lock_cache();
        if let Some(entry) = state.catalog.get(&mem_key) {
            if memory_entry_fresh(entry, &fingerprint, max_age) {
                return Ok(entry.catalog.clone());
            }
        }
    }

    let flight_lock = catalog_flight_lock(&mem_key);
    let _flight = flight_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Recompute under the flight lock so waiters arriving after the leader updated
    // `models.json` or sign-in files compare against post-fetch stamps and hit cache.
    let fingerprint =
        build_fingerprint(owner_user_id, account_profile, environment, None).unwrap_or(fingerprint);

    let start_generation = {
        let state = lock_cache();
        if let Some(entry) = state.catalog.get(&mem_key) {
            if memory_entry_fresh(entry, &fingerprint, max_age) {
                return Ok(entry.catalog.clone());
            }
        }
        state
            .profile_generation
            .get(&profile_key)
            .copied()
            .unwrap_or(0)
    };

    if let Ok(bytes) = std::fs::read(&disk_path) {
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
                        .insert(disk_path.clone());
                    state.catalog.insert(
                        mem_key,
                        MemoryCatalogEntry {
                            fetched_at: now,
                            initial_age: elapsed,
                            #[cfg(any(test, feature = "test-support"))]
                            aged_by: Duration::ZERO,
                            expires_at: now + remaining,
                            fingerprint,
                            catalog: disk_entry.catalog.clone(),
                            disk_path,
                        },
                    );
                    return Ok(disk_entry.catalog);
                }
            }
        }
    }

    let catalog = fetch()?;
    if catalog.has_connected_models() {
        let post_fingerprint = build_fingerprint(owner_user_id, account_profile, environment, None)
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
                persist_json(&disk_path, &payload);
            }
            let now = Instant::now();
            state
                .known_disk_paths
                .entry(profile_key)
                .or_default()
                .insert(disk_path.clone());
            state.catalog.insert(
                mem_key,
                MemoryCatalogEntry {
                    fetched_at: now,
                    initial_age: Duration::ZERO,
                    #[cfg(any(test, feature = "test-support"))]
                    aged_by: Duration::ZERO,
                    expires_at: now + OPENCODE_CATALOG_CACHE_TTL,
                    fingerprint: post_fingerprint,
                    catalog: catalog.clone(),
                    disk_path,
                },
            );
        }
    }
    Ok(catalog)
}

/// Reads a stored OpenCode catalog from memory or disk without ever starting `opencode serve`.
/// Returns `Some((catalog, true))` when fresh and fingerprint-matched, or
/// `Some((catalog, false))` when an older non-invalidated stored list exists.
pub fn load_stored_opencode_catalog(
    state_root: &Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Option<(OpenCodeProviderCatalog, bool)> {
    let fingerprint = build_fingerprint(owner_user_id, account_profile, environment, None)?;
    let mem_key = (
        state_root.to_path_buf(),
        owner_user_id.to_string(),
        account_profile.to_string(),
    );
    let profile_key = (owner_user_id.to_string(), account_profile.to_string());
    let disk_path = catalog_disk_path(state_root, owner_user_id, account_profile);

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

    let bytes = std::fs::read(&disk_path).ok()?;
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
                .insert(disk_path.clone());
            state.catalog.insert(
                mem_key,
                MemoryCatalogEntry {
                    fetched_at: now,
                    initial_age: elapsed,
                    #[cfg(any(test, feature = "test-support"))]
                    aged_by: Duration::ZERO,
                    expires_at: now + remaining,
                    fingerprint,
                    catalog: disk_entry.catalog.clone(),
                    disk_path,
                },
            );
            return Some((disk_entry.catalog, true));
        }
    }
    Some((disk_entry.catalog, false))
}

/// Returns a cached OpenCode installed-skills snapshot when the binary,
/// account config, project config, and TTL all match. Callers still verify
/// on-disk skill files and rehash every complete package before using it.
pub fn get_cached_opencode_skills(
    state_root: &Path,
    owner_user_id: &str,
    account_profile: &str,
    execution_id: &str,
    cwd: &Path,
    environment: &BTreeMap<String, String>,
) -> Option<CachedOpenCodeSkills> {
    let fingerprint = build_fingerprint(owner_user_id, account_profile, environment, Some(cwd))?;
    let mem_key = (
        state_root.to_path_buf(),
        owner_user_id.to_string(),
        account_profile.to_string(),
        execution_id.to_string(),
    );
    let profile_key = (owner_user_id.to_string(), account_profile.to_string());
    let disk_path = skills_disk_path(state_root, owner_user_id, account_profile, execution_id);

    {
        let state = lock_cache();
        if let Some(entry) = state.skills.get(&mem_key) {
            if entry.fingerprint == fingerprint && Instant::now() < entry.expires_at {
                return Some(entry.skills.clone());
            }
        }
    }

    let bytes = std::fs::read(&disk_path).ok()?;
    let disk_entry = serde_json::from_slice::<DiskSkillsEntry>(&bytes).ok()?;
    let now_ms = crate::session::unix_epoch_ms();
    let mut state = lock_cache();
    let floor = state.invalidated_at_unix_ms.get(&profile_key).copied();
    if disk_entry.schema_version == CACHE_SCHEMA_VERSION && disk_entry.fingerprint == fingerprint {
        if let Some(remaining) = remaining_disk_ttl(disk_entry.cached_at_unix_ms, now_ms, floor) {
            state
                .known_disk_paths
                .entry(profile_key)
                .or_default()
                .insert(disk_path.clone());
            state.skills.insert(
                mem_key,
                MemorySkillsEntry {
                    expires_at: Instant::now() + remaining,
                    fingerprint,
                    skills: disk_entry.skills.clone(),
                    disk_path,
                },
            );
            return Some(disk_entry.skills);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn store_cached_opencode_skills(
    state_root: &Path,
    owner_user_id: &str,
    account_profile: &str,
    execution_id: &str,
    cwd: &Path,
    environment: &BTreeMap<String, String>,
    expected_generation: u64,
    skills: CachedOpenCodeSkills,
) {
    let Some(fingerprint) =
        build_fingerprint(owner_user_id, account_profile, environment, Some(cwd))
    else {
        return;
    };
    let mem_key = (
        state_root.to_path_buf(),
        owner_user_id.to_string(),
        account_profile.to_string(),
        execution_id.to_string(),
    );
    let profile_key = (owner_user_id.to_string(), account_profile.to_string());
    let disk_path = skills_disk_path(state_root, owner_user_id, account_profile, execution_id);
    let mut state = lock_cache();
    let current_generation = state
        .profile_generation
        .get(&profile_key)
        .copied()
        .unwrap_or(0);
    if current_generation != expected_generation {
        return;
    }
    let now_ms = crate::session::unix_epoch_ms();
    let disk_entry = DiskSkillsEntry {
        schema_version: CACHE_SCHEMA_VERSION,
        cached_at_unix_ms: now_ms,
        fingerprint: fingerprint.clone(),
        skills: skills.clone(),
    };
    if let Ok(payload) = serde_json::to_vec(&disk_entry) {
        persist_json(&disk_path, &payload);
    }
    state
        .known_disk_paths
        .entry(profile_key)
        .or_default()
        .insert(disk_path.clone());
    state.skills.insert(
        mem_key,
        MemorySkillsEntry {
            expires_at: Instant::now() + OPENCODE_CATALOG_CACHE_TTL,
            fingerprint,
            skills,
            disk_path,
        },
    );
}

pub fn invalidate_opencode_catalog_and_skills_cache(owner_user_id: &str, account_profile: &str) {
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
        state.skills.retain(|(_, owner, profile, _), entry| {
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
    use crate::provider::{OpenCodeProviderInfo, OpenCodeProviderModel};
    use crate::skill::v2::NativeSkillExposure;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fake_bin(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn sample_catalog(model_id: &str) -> OpenCodeProviderCatalog {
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
                id: "opencode".to_string(),
                name: "OpenCode".to_string(),
                models,
                remote_machine_aliases: Vec::new(),
            }],
            default: BTreeMap::new(),
            connected: vec!["opencode".to_string()],
        }
    }

    fn clear_memory_entries_for_root(state_root: &Path) {
        let mut state = lock_cache();
        state.catalog.retain(|(root, _, _), _| root != state_root);
        state.skills.retain(|(root, _, _, _), _| root != state_root);
    }

    #[test]
    fn catalog_cache_avoids_repeat_fetches_survives_memory_clear_and_invalidates_on_changes() {
        let _env = crate::env_lock::lock();
        let prev_bin = std::env::var_os("CHARIOX_OPENCODE_BIN");
        let temp = crate::test_support::TestTempDir::new("opencode-catalog-cache");
        let state_root = temp.path().join("state");
        let bin = fake_bin(temp.path(), "opencode", "#!/bin/sh\necho opencode v2.6.7\n");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &bin);

        let data_home = temp.path().join("xdg-data");
        let config_home = temp.path().join("xdg-config");
        let cache_home = temp.path().join("xdg-cache");
        std::fs::create_dir_all(data_home.join("opencode")).unwrap();
        std::fs::create_dir_all(config_home.join("opencode")).unwrap();
        std::fs::create_dir_all(cache_home.join("opencode")).unwrap();
        let auth_path = data_home.join("opencode/credentials.json");
        std::fs::write(&auth_path, r#"[{"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"k1"}}]"#).unwrap();

        let mut env = BTreeMap::new();
        env.insert("XDG_DATA_HOME".into(), data_home.display().to_string());
        env.insert("XDG_CONFIG_HOME".into(), config_home.display().to_string());
        env.insert("XDG_CACHE_HOME".into(), cache_home.display().to_string());

        let fetches = AtomicUsize::new(0);
        let run_fetch = |model: &str| {
            load_or_fetch_opencode_catalog_with_max_age(
                &state_root,
                "owner-1",
                "default",
                &env,
                None,
                || {
                    fetches.fetch_add(1, Ordering::SeqCst);
                    Ok(sample_catalog(model))
                },
            )
            .unwrap()
        };

        // 1. First load is a cold miss (1 fetch).
        let first = run_fetch("model-v1");
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        assert!(first.all[0].models.contains_key("model-v1"));

        // 2. Second load hits in-memory cache (0 additional spawns/fetches).
        let second = run_fetch("model-should-not-run");
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        assert!(second.all[0].models.contains_key("model-v1"));

        // 3. Clearing memory (simulating kernel restart) still hits disk cache (0 fetches).
        clear_memory_entries_for_root(&state_root);
        let from_disk = run_fetch("model-should-not-run");
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        assert!(from_disk.all[0].models.contains_key("model-v1"));

        // 4. Changing the sign-ins invalidates both memory and disk caches.
        std::fs::write(
            &auth_path,
            r#"[{"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"k2-longer-credential"}}]"#,
        )
        .unwrap();
        let after_auth = run_fetch("model-v2");
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
        assert!(after_auth.all[0].models.contains_key("model-v2"));

        // 5. Upgrading/replacing the opencode binary invalidates the cache.
        let bin_v2 = fake_bin(
            temp.path(),
            "opencode-v2",
            "#!/bin/sh\necho 1.20.0-upgraded\n",
        );
        std::env::set_var("CHARIOX_OPENCODE_BIN", &bin_v2);
        let after_bin = run_fetch("model-v3");
        assert_eq!(fetches.load(Ordering::SeqCst), 3);
        assert!(after_bin.all[0].models.contains_key("model-v3"));

        // 6. Explicit profile invalidation removes memory & disk entries and forces re-fetch.
        invalidate_opencode_catalog_and_skills_cache("owner-1", "default");
        let after_invalidate = run_fetch("model-v4");
        assert_eq!(fetches.load(Ordering::SeqCst), 4);
        assert!(after_invalidate.all[0].models.contains_key("model-v4"));

        match prev_bin {
            Some(v) => std::env::set_var("CHARIOX_OPENCODE_BIN", v),
            None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
        }
    }

    #[test]
    fn skills_cache_persists_to_disk_and_invalidates_on_config_or_profile_invalidation() {
        let _env = crate::env_lock::lock();
        let prev_bin = std::env::var_os("CHARIOX_OPENCODE_BIN");
        let temp = crate::test_support::TestTempDir::new("opencode-skills-cache");
        let state_root = temp.path().join("state");
        let project_dir = temp.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        let bin = fake_bin(temp.path(), "opencode", "#!/bin/sh\necho opencode v2.6.7\n");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &bin);

        let config_home = temp.path().join("xdg-config");
        std::fs::create_dir_all(config_home.join("opencode")).unwrap();
        let mut env = BTreeMap::new();
        env.insert("XDG_CONFIG_HOME".into(), config_home.display().to_string());

        let snapshot = CachedOpenCodeSkills {
            provider_version: "2.6.7".into(),
            candidates: vec![NativeSkillCandidate {
                name: "demo".into(),
                description: "Demo skill".into(),
                skill_file: PathBuf::from("<built-in>"),
                exposure: NativeSkillExposure::Confirmed,
                supports_load_ack: true,
                observed_body_digest: None,
                built_in_body: Some("Use demo".into()),
                discovery_error: None,
                plugin: None,
            }],
            physical_digests: BTreeMap::new(),
            on_disk_entries: Vec::new(),
        };
        let generation = opencode_cache_profile_generation("owner-2", "default");
        store_cached_opencode_skills(
            &state_root,
            "owner-2",
            "default",
            "installed:opencode:d1:p1",
            &project_dir,
            &env,
            generation,
            snapshot.clone(),
        );
        // Hit after memory clear (simulating kernel restart).
        clear_memory_entries_for_root(&state_root);
        let hit = get_cached_opencode_skills(
            &state_root,
            "owner-2",
            "default",
            "installed:opencode:d1:p1",
            &project_dir,
            &env,
        );
        assert_eq!(hit, Some(snapshot.clone()));

        // Editing project .opencode/opencode.json invalidates the skills cache.
        std::fs::create_dir_all(project_dir.join(".opencode")).unwrap();
        std::fs::write(
            project_dir.join(".opencode/opencode.json"),
            r#"{"skills":{}}"#,
        )
        .unwrap();
        let after_dot_config = get_cached_opencode_skills(
            &state_root,
            "owner-2",
            "default",
            "installed:opencode:d1:p1",
            &project_dir,
            &env,
        );
        assert!(after_dot_config.is_none());

        // Re-store and verify editing XDG config.json invalidates too.
        let generation2 = opencode_cache_profile_generation("owner-2", "default");
        store_cached_opencode_skills(
            &state_root,
            "owner-2",
            "default",
            "installed:opencode:d1:p1",
            &project_dir,
            &env,
            generation2,
            snapshot.clone(),
        );
        std::fs::write(config_home.join("opencode/config.json"), r#"{"a":1}"#).unwrap();
        assert!(get_cached_opencode_skills(
            &state_root,
            "owner-2",
            "default",
            "installed:opencode:d1:p1",
            &project_dir,
            &env,
        )
        .is_none());

        // Invalidating while a fetch is in flight prevents stale writes to memory or disk.
        let gen_before_invalidation = opencode_cache_profile_generation("owner-2", "default");
        invalidate_opencode_catalog_and_skills_cache("owner-2", "default");
        store_cached_opencode_skills(
            &state_root,
            "owner-2",
            "default",
            "installed:opencode:d1:p1",
            &project_dir,
            &env,
            gen_before_invalidation,
            snapshot,
        );
        assert!(get_cached_opencode_skills(
            &state_root,
            "owner-2",
            "default",
            "installed:opencode:d1:p1",
            &project_dir,
            &env,
        )
        .is_none());

        match prev_bin {
            Some(v) => std::env::set_var("CHARIOX_OPENCODE_BIN", v),
            None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
        }
    }

    #[test]
    fn in_flight_invalidation_skips_stale_catalog_write_and_disk_hydration_preserves_ttl() {
        let _env = crate::env_lock::lock();
        let prev_bin = std::env::var_os("CHARIOX_OPENCODE_BIN");
        let temp = crate::test_support::TestTempDir::new("opencode-catalog-race-ttl");
        let state_root = temp.path().join("state");
        let bin = fake_bin(temp.path(), "opencode", "#!/bin/sh\necho opencode v2.6.7\n");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &bin);

        let config_home = temp.path().join("xdg-config");
        std::fs::create_dir_all(config_home.join("opencode")).unwrap();
        let mut env = BTreeMap::new();
        env.insert("XDG_CONFIG_HOME".into(), config_home.display().to_string());

        // In-flight invalidation during fetch() must prevent caching the stale result.
        let stale = load_or_fetch_opencode_catalog_with_max_age(
            &state_root,
            "owner-3",
            "default",
            &env,
            None,
            || {
                invalidate_opencode_catalog_and_skills_cache("owner-3", "default");
                Ok(sample_catalog("stale-model"))
            },
        )
        .unwrap();
        assert!(stale.all[0].models.contains_key("stale-model"));

        let fetches = AtomicUsize::new(0);
        let fresh = load_or_fetch_opencode_catalog_with_max_age(
            &state_root,
            "owner-3",
            "default",
            &env,
            None,
            || {
                fetches.fetch_add(1, Ordering::SeqCst);
                Ok(sample_catalog("fresh-model"))
            },
        )
        .unwrap();
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        assert!(fresh.all[0].models.contains_key("fresh-model"));

        // Hydrating a near-expiry disk entry preserves only remaining TTL (not a fresh 6h).
        let ttl_ms = OPENCODE_CATALOG_CACHE_TTL.as_millis() as u64;
        let now_ms = crate::session::unix_epoch_ms();
        let remaining = remaining_disk_ttl(now_ms.saturating_sub(ttl_ms - 1_500), now_ms, None)
            .expect("entry with 1.5s left should still be fresh");
        assert!(remaining <= Duration::from_millis(1_500));
        assert!(remaining_disk_ttl(now_ms.saturating_sub(ttl_ms), now_ms, None).is_none());

        match prev_bin {
            Some(v) => std::env::set_var("CHARIOX_OPENCODE_BIN", v),
            None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
        }
    }

    #[test]
    fn concurrent_catalog_misses_share_one_fetch_and_max_age_renews_once() {
        use std::sync::Barrier;

        crate::test_support::isolated_env_test!();
        let temp = crate::test_support::TestTempDir::new("opencode-catalog-single-flight");
        let state_root = temp.path().join("state");
        let bin = fake_bin(temp.path(), "opencode", "#!/bin/sh\necho opencode v2.6.7\n");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &bin);

        let config_home = temp.path().join("xdg-config");
        std::fs::create_dir_all(config_home.join("opencode")).unwrap();
        let mut env = BTreeMap::new();
        env.insert("XDG_CONFIG_HOME".into(), config_home.display().to_string());

        let fetches = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let state_root = state_root.clone();
                let env = env.clone();
                let fetches = Arc::clone(&fetches);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    load_or_fetch_opencode_catalog_with_max_age(
                        &state_root,
                        "owner-sf",
                        "default",
                        &env,
                        None,
                        || {
                            fetches.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(80));
                            Ok(sample_catalog("model-v1"))
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for handle in handles {
            assert!(handle.join().unwrap().all[0]
                .models
                .contains_key("model-v1"));
        }
        assert_eq!(
            fetches.load(Ordering::SeqCst),
            1,
            "concurrent OpenCode catalog misses for one account must share one fetch"
        );

        // Age 10 minutes: silent read (24h) still hits cache; picker max_age (5m) renews once.
        age_opencode_catalog_cache_for_test(
            &state_root,
            "owner-sf",
            "default",
            Duration::from_secs(600),
        );
        let silent = load_or_fetch_opencode_catalog_with_max_age(
            &state_root,
            "owner-sf",
            "default",
            &env,
            None,
            || {
                fetches.fetch_add(1, Ordering::SeqCst);
                Ok(sample_catalog("unexpected"))
            },
        )
        .unwrap();
        assert!(silent.all[0].models.contains_key("model-v1"));
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        let picker_barrier = Arc::new(Barrier::new(3));
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let state_root = state_root.clone();
                let env = env.clone();
                let fetches = Arc::clone(&fetches);
                let barrier = Arc::clone(&picker_barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    load_or_fetch_opencode_catalog_with_max_age(
                        &state_root,
                        "owner-sf",
                        "default",
                        &env,
                        Some(Duration::from_secs(300)),
                        || {
                            fetches.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(80));
                            Ok(sample_catalog("model-v2"))
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for handle in handles {
            assert!(handle.join().unwrap().all[0]
                .models
                .contains_key("model-v2"));
        }
        assert_eq!(
            fetches.load(Ordering::SeqCst),
            2,
            "concurrent picker refreshes past 5m must share exactly one renewal"
        );
    }

    #[test]
    fn disk_hydrated_old_catalog_preserves_age_for_picker_max_age() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("opencode-disk-initial-age");
        let state_root = root.path().join("state");
        let bin = root.path().join("opencode");
        std::fs::write(&bin, "#!/bin/sh\necho opencode v2.6.7\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).unwrap();
        }
        std::env::set_var("CHARIOX_OPENCODE_BIN", &bin);

        let env = BTreeMap::new();
        let seeded = load_or_fetch_opencode_catalog_with_max_age(
            &state_root,
            "owner-disk-age",
            "default",
            &env,
            None,
            || Ok(sample_catalog("model-disk")),
        )
        .unwrap();
        assert!(seeded.all[0].models.contains_key("model-disk"));

        // Backdate the on-disk entry by 6 hours and drop memory so the next silent
        // load hydrates from disk (recording `initial_age: ~6h` without clamping).
        let disk_path = catalog_disk_path(&state_root, "owner-disk-age", "default");
        let mut disk_entry: DiskCatalogEntry =
            serde_json::from_slice(&std::fs::read(&disk_path).unwrap()).unwrap();
        disk_entry.cached_at_unix_ms =
            crate::session::unix_epoch_ms().saturating_sub(6 * 3600 * 1000);
        std::fs::write(&disk_path, serde_json::to_vec(&disk_entry).unwrap()).unwrap();
        {
            let mut state = lock_cache();
            state.catalog.clear();
        }

        // Silent hydration (max_age = None) serves the 6h-old disk copy with 0 fetches.
        let hydrated = load_or_fetch_opencode_catalog_with_max_age(
            &state_root,
            "owner-disk-age",
            "default",
            &env,
            None,
            || panic!("silent hydration of 6h-old disk entry must not refetch"),
        )
        .unwrap();
        assert!(hydrated.all[0].models.contains_key("model-disk"));

        // Model-picker read (max_age = 5m) sees initial_age (~6h) >= 5m and refreshes.
        let mut refreshed = false;
        let picker = load_or_fetch_opencode_catalog_with_max_age(
            &state_root,
            "owner-disk-age",
            "default",
            &env,
            Some(Duration::from_secs(300)),
            || {
                refreshed = true;
                Ok(sample_catalog("model-picker-fresh"))
            },
        )
        .unwrap();
        assert!(
            refreshed,
            "6h-old disk-hydrated entry must refresh under 5m picker max_age"
        );
        assert!(picker.all[0].models.contains_key("model-picker-fresh"));
    }

    #[test]
    fn opencode_catalog_cache_recomputes_fingerprint_after_fetch_mutates_models_cache() {
        use std::sync::Barrier;

        crate::test_support::isolated_env_test!();
        let temp = crate::test_support::TestTempDir::new("opencode-catalog-post-fetch-fp");
        let state_root = temp.path().join("state");
        let bin = fake_bin(temp.path(), "opencode", "#!/bin/sh\necho opencode v2.6.7\n");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &bin);

        let cache_home = temp.path().join("xdg-cache");
        std::fs::create_dir_all(cache_home.join("opencode")).unwrap();
        let models_cache = cache_home.join("opencode/models.json");
        std::fs::write(&models_cache, r#"{"v":1}"#).unwrap();

        let mut env = BTreeMap::new();
        env.insert("XDG_CACHE_HOME".into(), cache_home.display().to_string());

        let fetches = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(3));
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let state_root = state_root.clone();
                let env = env.clone();
                let fetches = Arc::clone(&fetches);
                let barrier = Arc::clone(&barrier);
                let models_cache = models_cache.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    load_or_fetch_opencode_catalog_with_max_age(
                        &state_root,
                        "owner-r2362-oc",
                        "default",
                        &env,
                        None,
                        || {
                            let n = fetches.fetch_add(1, Ordering::SeqCst) + 1;
                            // Real `opencode serve` updates `models.json` during startup.
                            std::fs::write(
                                &models_cache,
                                format!(r#"{{"v":{},"updated":"run-{n}"}}"#, n + 10),
                            )
                            .unwrap();
                            std::thread::sleep(Duration::from_millis(60));
                            Ok(sample_catalog("model-v1"))
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for handle in handles {
            assert!(handle.join().unwrap().all[0]
                .models
                .contains_key("model-v1"));
        }
        assert_eq!(
            fetches.load(Ordering::SeqCst),
            1,
            "concurrent OpenCode fetches that mutate models.json must share 1 fetch"
        );

        let second = load_or_fetch_opencode_catalog_with_max_age(
            &state_root,
            "owner-r2362-oc",
            "default",
            &env,
            None,
            || {
                fetches.fetch_add(1, Ordering::SeqCst);
                Ok(sample_catalog("unexpected"))
            },
        )
        .unwrap();
        assert!(second.all[0].models.contains_key("model-v1"));

        clear_memory_entries_for_root(&state_root);
        let from_disk = load_or_fetch_opencode_catalog_with_max_age(
            &state_root,
            "owner-r2362-oc",
            "default",
            &env,
            None,
            || {
                fetches.fetch_add(1, Ordering::SeqCst);
                Ok(sample_catalog("unexpected"))
            },
        )
        .unwrap();
        assert!(from_disk.all[0].models.contains_key("model-v1"));
        assert_eq!(
            fetches.load(Ordering::SeqCst),
            1,
            "post-fetch fingerprint must match memory and disk cache on subsequent reads"
        );
    }
}
