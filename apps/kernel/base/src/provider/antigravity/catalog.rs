//! Live Antigravity ACP model catalog, authentication probe, and logout helpers.
//!
//! Model discovery is fully dynamic: `agy acp` reports the user's current
//! account model families (`configOptions[id="model"]`), per-model thinking
//! levels (`models.availableModels` + `configOptions[category="thought_level"]`),
//! and default model directly from Google Antigravity, so newly launched models
//! appear automatically without hardcoded lists.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::provider::{
    OpenCodeProviderCatalog, OpenCodeProviderInfo, OpenCodeProviderModel, ProviderAuthStatus,
};
use crate::runtime::bounded_process::BoundedChildExt as _;

use super::{
    antigravity_acp_profile_args, antigravity_acp_profile_env, antigravity_provider_env_remove,
    resolve_antigravity_executable, ANTIGRAVITY_GEMINI_DIR_ENV,
};

const ANTIGRAVITY_PROBE_MEMORY_TTL: Duration = Duration::from_secs(60);

const ANTIGRAVITY_PROBE_INITIALIZE_TIMEOUT: Duration = Duration::from_secs(30);
const ANTIGRAVITY_PROBE_SESSION_TIMEOUT: Duration = Duration::from_secs(30);
const ANTIGRAVITY_PROBE_LOG_MAX_BYTES: u64 = 512 * 1024;
const KNOWN_EFFORT_SUFFIXES: &[(&str, &str)] = &[
    ("minimal", "Minimal"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra High"),
    ("max", "Max"),
];

#[derive(Clone)]
struct CachedAntigravityProbe {
    observed_at: Instant,
    executable_revision: Option<String>,
    catalog: OpenCodeProviderCatalog,
    auth_status: ProviderAuthStatus,
}

static ANTIGRAVITY_ACCOUNT_CACHE: OnceLock<Mutex<BTreeMap<String, CachedAntigravityProbe>>> =
    OnceLock::new();

pub fn antigravity_provider_catalog(
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> OpenCodeProviderCatalog {
    let Ok(executable) = resolve_antigravity_executable() else {
        return empty_antigravity_catalog(false);
    };
    let executable_revision = crate::provider::provider_executable_revision(&executable);
    let key = cache_key(owner_user_id, account_profile);
    if let Some(cached) = get_cached_probe(&key, executable_revision.as_deref()) {
        return cached.catalog;
    }
    match probe_antigravity_acp(&executable, account_profile, environment) {
        Ok(result) => {
            store_cached_probe(key, result.clone());
            result.catalog
        }
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.provider.antigravity",
                "Antigravity live catalog probe failed; returning empty catalog entry",
                json!({
                    "account_profile": account_profile,
                    "error": error.to_string(),
                }),
            );
            empty_antigravity_catalog(false)
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn antigravity_provider_catalog_cached(
    state_root: &std::path::Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> OpenCodeProviderCatalog {
    antigravity_provider_catalog_cached_with_max_age(
        state_root,
        owner_user_id,
        account_profile,
        environment,
        None,
    )
}

pub fn antigravity_provider_catalog_cached_with_max_age(
    state_root: &std::path::Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
    max_age: Option<std::time::Duration>,
) -> OpenCodeProviderCatalog {
    if crate::shutdown::cancelled() {
        return empty_antigravity_catalog(false);
    }
    let Ok(executable) = resolve_antigravity_executable() else {
        return empty_antigravity_catalog(false);
    };
    super::catalog_cache::load_or_probe_antigravity_catalog_with_max_age(
        state_root,
        &executable,
        owner_user_id,
        account_profile,
        environment,
        max_age,
        || match probe_antigravity_acp(&executable, account_profile, environment) {
            Ok(result) => {
                store_cached_probe(cache_key(owner_user_id, account_profile), result.clone());
                Some(result.catalog)
            }
            Err(error) => {
                if !crate::shutdown::cancelled() {
                    crate::logging::warn_with_fields(
                        "daemon.provider.antigravity",
                        "Antigravity live catalog probe failed; returning empty catalog entry",
                        json!({
                            "account_profile": account_profile,
                            "error": error.to_string(),
                        }),
                    );
                }
                None
            }
        },
    )
    .unwrap_or_else(|| empty_antigravity_catalog(false))
}

/// Returns the stored Antigravity catalog (memory/disk cache, or empty fallback) without
/// spawning `agy`. The boolean is `true` only when a fresh fingerprint-matched cache hit.
pub fn antigravity_provider_catalog_stored(
    state_root: &std::path::Path,
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> (OpenCodeProviderCatalog, bool) {
    let Ok(executable) = resolve_antigravity_executable() else {
        return (empty_antigravity_catalog(false), false);
    };
    super::catalog_cache::load_stored_antigravity_catalog(
        state_root,
        &executable,
        owner_user_id,
        account_profile,
        environment,
    )
    .unwrap_or_else(|| (empty_antigravity_catalog(false), false))
}

pub fn antigravity_auth_status(
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Result<ProviderAuthStatus, DaemonError> {
    let executable = resolve_antigravity_executable()?;
    let key = cache_key(owner_user_id, account_profile);
    let result = probe_antigravity_acp(&executable, account_profile, environment)?;
    if result.catalog.connected.is_empty() {
        super::catalog_cache::invalidate_profile_disk_and_memory(owner_user_id, account_profile);
    }
    store_cached_probe(key, result.clone());
    Ok(result.auth_status)
}

pub fn logout_antigravity(
    owner_user_id: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Result<(), DaemonError> {
    let executable = resolve_antigravity_executable()?;
    invalidate_antigravity_account_catalog(owner_user_id, account_profile);

    let (mut child, mut stdin, receiver) =
        spawn_antigravity_probe_process(&executable, environment, None, "logout_antigravity")?;

    let result = (|| -> Result<(), DaemonError> {
        send_acp_request(
            &mut stdin,
            1,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientInfo": {
                    "name": "chariox",
                    "title": "Chariox",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
            }),
        )?;
        let _ = wait_for_acp_response(&receiver, 1, ANTIGRAVITY_PROBE_INITIALIZE_TIMEOUT)?;

        send_acp_request(&mut stdin, 2, "logout", json!({}))?;
        let response = wait_for_acp_response(&receiver, 2, ANTIGRAVITY_PROBE_SESSION_TIMEOUT)?;
        if let Some(error) = response.get("error") {
            let code = error
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            // Method not found (-32601) or already signed out (-32000): fall back to clearing profile token file.
            if code != -32601 && code != -32000 {
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Antigravity logout failed");
                return Err(DaemonError::LocalTransport {
                    operation: "logout_antigravity",
                    message: message.to_string(),
                });
            }
        }
        Ok(())
    })();

    stop_probe_child(&mut child);

    // Also remove any isolated profile file-storage auth files if present.
    if let Some(gemini_dir) = environment
        .get(ANTIGRAVITY_GEMINI_DIR_ENV)
        .map(String::as_str)
        .filter(|dir| !dir.is_empty())
    {
        let app_data_dir =
            std::path::Path::new(gemini_dir).join(super::ANTIGRAVITY_APP_DATA_DIR_NAME);
        for relative in ["antigravity-oauth-token", "cache/acp-auth-state.json"] {
            let _ = std::fs::remove_file(app_data_dir.join(relative));
        }
    }

    invalidate_antigravity_account_catalog(owner_user_id, account_profile);

    result
}

pub fn invalidate_antigravity_account_catalog(owner_user_id: &str, account_profile: &str) {
    super::catalog_cache::invalidate_profile_disk_and_memory(owner_user_id, account_profile);
    let Some(cache) = ANTIGRAVITY_ACCOUNT_CACHE.get() else {
        return;
    };
    let key = cache_key(owner_user_id, account_profile);
    if let Ok(mut guard) = cache.lock() {
        guard.remove(&key);
    }
}

pub fn shutdown_antigravity_account_catalogs() {
    super::catalog_cache::clear_memory_cache();
    let Some(cache) = ANTIGRAVITY_ACCOUNT_CACHE.get() else {
        return;
    };
    if let Ok(mut guard) = cache.lock() {
        guard.clear();
    }
}

fn cache_key(owner_user_id: &str, account_profile: &str) -> String {
    format!("{owner_user_id}\0{account_profile}")
}

fn get_cached_probe(
    key: &str,
    expected_executable_revision: Option<&str>,
) -> Option<CachedAntigravityProbe> {
    let cache = ANTIGRAVITY_ACCOUNT_CACHE.get()?;
    let guard = cache.lock().ok()?;
    let entry = guard.get(key)?;
    (entry.observed_at.elapsed() < ANTIGRAVITY_PROBE_MEMORY_TTL
        && entry.executable_revision.as_deref() == expected_executable_revision)
        .then(|| entry.clone())
}

fn store_cached_probe(key: String, entry: CachedAntigravityProbe) {
    let cache = ANTIGRAVITY_ACCOUNT_CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, entry);
    }
}

fn probe_antigravity_acp(
    executable: &std::path::Path,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Result<CachedAntigravityProbe, DaemonError> {
    let executable_revision = crate::provider::provider_executable_revision(executable);
    let probe_log = tempfile::Builder::new()
        .prefix("chariox-agy-probe-")
        .suffix(".log")
        .tempfile()
        .ok();
    let probe_log_path = probe_log.as_ref().map(|file| file.path().to_path_buf());
    let (mut child, mut stdin, receiver) = spawn_antigravity_probe_process(
        executable,
        environment,
        probe_log_path.as_deref(),
        "probe_antigravity_acp",
    )?;

    let outcome = (|| -> Result<CachedAntigravityProbe, DaemonError> {
        send_acp_request(
            &mut stdin,
            1,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientInfo": {
                    "name": "chariox",
                    "title": "Chariox",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
            }),
        )?;
        let init_response =
            wait_for_acp_response(&receiver, 1, ANTIGRAVITY_PROBE_INITIALIZE_TIMEOUT)?;
        let detected_version = init_response
            .get("result")
            .and_then(|result| result.get("agentInfo"))
            .and_then(|info| info.get("version"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|version| !version.is_empty())
            .map(str::to_string);

        let cwd = std::env::temp_dir().display().to_string();
        send_acp_request(
            &mut stdin,
            2,
            "session/new",
            json!({
                "cwd": cwd,
                "mcpServers": [],
            }),
        )?;
        let session_response =
            wait_for_acp_response(&receiver, 2, ANTIGRAVITY_PROBE_SESSION_TIMEOUT)?;

        if let Some(error) = session_response.get("error") {
            let code = error
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Antigravity session initialization failed");
            let unauthenticated = code == -32000
                || message.to_ascii_lowercase().contains("auth")
                || message.to_ascii_lowercase().contains("login")
                || message.to_ascii_lowercase().contains("sign in")
                || message.contains("No browser is available");
            let auth_state = if unauthenticated {
                "not_configured"
            } else {
                "error"
            };
            return Ok(CachedAntigravityProbe {
                observed_at: Instant::now(),
                executable_revision: executable_revision.clone(),
                catalog: empty_antigravity_catalog(false),
                auth_status: ProviderAuthStatus {
                    provider: "antigravity".to_string(),
                    account_profile: account_profile.to_string(),
                    auth_state: auth_state.to_string(),
                    identity_summary: None,
                    plan: None,
                    detected_version,
                    login_hint: Some(
                        "Sign in with Antigravity (`agy acp --login`) to load models.".to_string(),
                    ),
                },
            });
        }

        let result = session_response.get("result").unwrap_or(&Value::Null);
        let catalog = parse_antigravity_catalog_from_session(result, true);
        let plan = result
            .get("_meta")
            .and_then(|meta| meta.get("antigravity"))
            .and_then(|ag| ag.get("tier"))
            .and_then(|tier| tier.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        let auth_status = ProviderAuthStatus {
            provider: "antigravity".to_string(),
            account_profile: account_profile.to_string(),
            auth_state: "authenticated".to_string(),
            // Filled after the probe process exits from its private `--log-file`
            // so personal Google accounts sharing `default-cli-project` still carry
            // a real per-account identity.
            identity_summary: None,
            plan,
            detected_version,
            login_hint: None,
        };
        Ok(CachedAntigravityProbe {
            observed_at: Instant::now(),
            executable_revision,
            catalog,
            auth_status,
        })
    })();

    stop_probe_child(&mut child);
    let mut outcome = outcome;
    if let (Ok(probe), Some(path)) = (&mut outcome, probe_log_path.as_deref()) {
        if probe.auth_status.auth_state == "authenticated" {
            probe.auth_status.identity_summary = read_antigravity_authenticated_email(path);
        }
    }
    drop(probe_log);
    outcome
}

/// Converts an ACP `session/new` (or `session/resume`) result object into a
/// Chariox `OpenCodeProviderCatalog`.
///
/// Combines:
/// 1. `configOptions` with `id == "model"` or `category == "model"` for the
///    canonical base model list (e.g. `gemini-4-neon`, `claude-opus-5-5`).
/// 2. `models.availableModels` (e.g. `gemini-4-neon-low`, `gemini-4-neon-high`,
///    `gemini-4-neon-xhigh`) to automatically derive per-model thinking effort
///    variants without issuing N sequential RPCs.
/// 3. `configOptions` with `category == "thought_level"` for the active model's
///    explicit thinking option labels.
pub fn parse_antigravity_catalog_from_session(
    session_result: &Value,
    connected: bool,
) -> OpenCodeProviderCatalog {
    let config_options = session_result
        .get("configOptions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let model_config = config_options.iter().find(|option| {
        option.get("id").and_then(Value::as_str) == Some("model")
            || option.get("category").and_then(Value::as_str) == Some("model")
    });
    let thought_config = config_options.iter().find(|option| {
        matches!(
            option.get("category").and_then(Value::as_str),
            Some("thought_level" | "thinking")
        )
    });

    let active_thought_variants = extract_thought_variants(thought_config);
    let available_models = session_result
        .get("models")
        .and_then(|models| models.get("availableModels"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let available_model_ids = available_models
        .iter()
        .filter_map(|entry| entry.get("modelId").and_then(Value::as_str))
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect::<Vec<_>>();

    let mut base_entries: Vec<(String, String)> = Vec::new();
    if let Some(options) = model_config
        .and_then(|config| config.get("options"))
        .and_then(Value::as_array)
    {
        for entry in options {
            collect_select_model_entries(entry, &mut base_entries);
        }
    }

    // Fallback: if the ACP runtime only returned `models.availableModels` without
    // `configOptions[id="model"]`, use `availableModels` directly.
    if base_entries.is_empty() {
        for entry in available_models {
            let Some(id) = entry
                .get("modelId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            if !base_entries.iter().any(|(existing, _)| existing == id) {
                base_entries.push((id.to_string(), name.to_string()));
            }
        }
    }

    let current_model = model_config
        .and_then(|config| config.get("currentValue"))
        .and_then(Value::as_str)
        .or_else(|| {
            session_result
                .get("models")
                .and_then(|models| models.get("currentModelId"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    let mut seen_names = std::collections::BTreeSet::new();
    let mut models = BTreeMap::new();
    for (id, raw_name) in &base_entries {
        let display_name = if seen_names.insert(raw_name.clone()) {
            raw_name.clone()
        } else {
            format!("{raw_name} ({id})")
        };

        let mut variants = derive_variants_for_model(id, &available_model_ids);
        if current_model.as_deref() == Some(id.as_str()) && !active_thought_variants.is_empty() {
            for (effort_id, meta) in &active_thought_variants {
                variants.insert(effort_id.clone(), meta.clone());
            }
        }

        models.insert(
            id.clone(),
            OpenCodeProviderModel {
                id: id.clone(),
                name: display_name,
                status: "available".to_string(),
                limit: None,
                variants,
                aliases: Vec::new(),
                service_tiers: Vec::new(),
                default_service_tier: None,
            },
        );
    }

    let mut default = BTreeMap::new();
    if let Some(default_model) = current_model
        .filter(|id| models.contains_key(id))
        .or_else(|| base_entries.first().map(|(id, _)| id.clone()))
    {
        default.insert("antigravity".to_string(), default_model);
    }

    OpenCodeProviderCatalog {
        all: vec![OpenCodeProviderInfo {
            id: "antigravity".to_string(),
            name: "Antigravity".to_string(),
            remote_machine_aliases: Vec::new(),
            models,
        }],
        default,
        connected: if connected {
            vec!["antigravity".to_string()]
        } else {
            Vec::new()
        },
    }
}

fn empty_antigravity_catalog(connected: bool) -> OpenCodeProviderCatalog {
    OpenCodeProviderCatalog {
        all: vec![OpenCodeProviderInfo {
            id: "antigravity".to_string(),
            name: "Antigravity".to_string(),
            remote_machine_aliases: Vec::new(),
            models: BTreeMap::new(),
        }],
        default: BTreeMap::new(),
        connected: if connected {
            vec!["antigravity".to_string()]
        } else {
            Vec::new()
        },
    }
}

fn collect_select_model_entries(entry: &Value, output: &mut Vec<(String, String)>) {
    if let Some(nested) = entry.get("options").and_then(Value::as_array) {
        for item in nested {
            collect_select_model_entries(item, output);
        }
        return;
    }
    let Some(value) = entry
        .get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    if output.iter().any(|(existing, _)| existing == value) {
        return;
    }
    let name = entry
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(value);
    output.push((value.to_string(), name.to_string()));
}

fn extract_thought_variants(option: Option<&Value>) -> BTreeMap<String, Value> {
    let mut variants = BTreeMap::new();
    let Some(options) = option
        .and_then(|option| option.get("options"))
        .and_then(Value::as_array)
    else {
        return variants;
    };
    for entry in options {
        if let Some(nested) = entry.get("options").and_then(Value::as_array) {
            for item in nested {
                push_thought_variant(item, &mut variants);
            }
        } else {
            push_thought_variant(entry, &mut variants);
        }
    }
    variants
}

fn push_thought_variant(entry: &Value, variants: &mut BTreeMap<String, Value>) {
    let Some(value) = entry
        .get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let name = entry
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(value);
    variants.insert(value.to_string(), json!({ "name": name }));
}

fn derive_variants_for_model(
    model_id: &str,
    available_model_ids: &[&str],
) -> BTreeMap<String, Value> {
    let prefix = format!("{model_id}-");
    let mut variants = BTreeMap::new();
    for candidate in available_model_ids {
        let Some(suffix) = candidate.strip_prefix(&prefix) else {
            continue;
        };
        if let Some((_, label)) = KNOWN_EFFORT_SUFFIXES
            .iter()
            .find(|(known, _)| *known == suffix)
        {
            variants.insert(suffix.to_string(), json!({ "name": label }));
        }
    }
    variants
}

fn spawn_antigravity_probe_process(
    executable: &std::path::Path,
    account_env: &BTreeMap<String, String>,
    log_file: Option<&std::path::Path>,
    operation: &'static str,
) -> Result<(Child, ChildStdin, Receiver<Value>), DaemonError> {
    let env = antigravity_acp_profile_env(account_env);
    let mut args = antigravity_acp_profile_args(account_env);
    if let Some(log_file) = log_file {
        args.push("--log-file".to_string());
        args.push(log_file.display().to_string());
    }
    let mut command = Command::new(executable);
    command
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in antigravity_provider_env_remove(None) {
        command.env_remove(name);
    }
    for name in crate::account_profile::provider_auth_env_vars("antigravity") {
        if !account_env.contains_key(*name) {
            command.env_remove(name);
        }
    }
    for (name, value) in &env {
        command.env(name, value);
    }
    let mut child = command
        .spawn()
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: format!("failed to start `agy acp`: {error}"),
        })?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation,
            message: "`agy acp` did not expose stdin".to_string(),
        })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation,
            message: "`agy acp` did not expose stdout".to_string(),
        })?;
    let (tx, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                if tx.send(value).is_err() {
                    break;
                }
            }
        }
    });
    Ok((child, stdin, receiver))
}

fn read_antigravity_authenticated_email(path: &std::path::Path) -> Option<String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(ANTIGRAVITY_PROBE_LOG_MAX_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    extract_antigravity_authenticated_email(&text)
}

fn extract_antigravity_authenticated_email(log_text: &str) -> Option<String> {
    let mut found = None;
    for line in log_text.lines() {
        if let Some(rest) = line.split("applyAuthResult: email=").nth(1) {
            let candidate = rest.split([',', ' ', '\t']).next().unwrap_or("");
            if let Some(email) = validate_antigravity_email(candidate) {
                found = Some(email);
            }
        } else if let Some(rest) = line.split("authenticated successfully as ").nth(1) {
            let candidate = rest.split_whitespace().next().unwrap_or("");
            if let Some(email) = validate_antigravity_email(candidate) {
                found = Some(email);
            }
        }
    }
    found
}

fn validate_antigravity_email(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches([',', ';', '.']);
    if trimmed.is_empty()
        || trimmed.len() > 254
        || !trimmed.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return None;
    }
    let (local, domain) = trimmed.split_once('@')?;
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn send_acp_request(
    stdin: &mut ChildStdin,
    id: u64,
    method: &str,
    params: Value,
) -> Result<(), DaemonError> {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    serde_json::to_writer(&mut *stdin, &payload).map_err(|error| DaemonError::LocalTransport {
        operation: "antigravity_acp_write",
        message: error.to_string(),
    })?;
    stdin
        .write_all(b"\n")
        .and_then(|_| stdin.flush())
        .map_err(|error| DaemonError::LocalTransport {
            operation: "antigravity_acp_write",
            message: error.to_string(),
        })
}

fn wait_for_acp_response(
    receiver: &Receiver<Value>,
    expected_id: u64,
    timeout: Duration,
) -> Result<Value, DaemonError> {
    let deadline = Instant::now() + timeout;
    loop {
        if crate::shutdown::cancelled() {
            return Err(DaemonError::LocalTransport {
                operation: "antigravity_acp_probe_cancelled",
                message: format!(
                    "Antigravity ACP probe cancelled during shutdown while waiting for request {expected_id}"
                ),
            });
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(DaemonError::LocalTransport {
                operation: "antigravity_acp_probe_timeout",
                message: format!(
                    "timed out waiting for Antigravity ACP response to request {expected_id}"
                ),
            });
        };
        match receiver.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(message) => {
                if message.get("id").and_then(Value::as_u64) == Some(expected_id) {
                    return Ok(message);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(DaemonError::LocalTransport {
                    operation: "antigravity_acp_probe_closed",
                    message: format!(
                        "Antigravity ACP process ended before answering request {expected_id}"
                    ),
                });
            }
        }
    }
}

fn stop_probe_child(child: &mut Child) {
    let _ = crate::runtime::process_health::terminate_process_tree(child.id());
    let _ = child.kill();
    let _ = child.bounded_wait();
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::parse_antigravity_catalog_from_session;

    #[test]
    fn parses_dynamic_models_and_per_model_thinking_variants_automatically() {
        let session = json!({
            "sessionId": "sess-1",
            "models": {
                "currentModelId": "gemini-4-neon-high",
                "availableModels": [
                    { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
                    { "modelId": "gemini-4-neon-medium", "name": "Gemini 4 Neon (Medium)" },
                    { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
                    { "modelId": "gemini-4-neon-xhigh", "name": "Gemini 4 Neon (XHigh)" },
                    { "modelId": "claude-opus-5-5-low", "name": "Claude Opus 5.5 (Low)" },
                    { "modelId": "claude-opus-5-5-high", "name": "Claude Opus 5.5 (High)" },
                    { "modelId": "brand-new-future-model-max", "name": "Brand New Future Model (Max)" },
                    { "modelId": "gpt-oss-120b-medium", "name": "GPT-OSS 120B (Medium)" }
                ]
            },
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "type": "select",
                    "currentValue": "gemini-4-neon",
                    "options": [
                        { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                        { "value": "claude-opus-5-5", "name": "Claude Opus 5.5" },
                        { "value": "brand-new-future-model", "name": "Brand New Future Model" },
                        { "value": "gpt-oss-120b-medium", "name": "GPT-OSS 120B (Medium)" }
                    ]
                },
                {
                    "id": "thought_level",
                    "category": "thought_level",
                    "type": "select",
                    "currentValue": "high",
                    "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "medium", "name": "Medium" },
                        { "value": "high", "name": "High" },
                        { "value": "xhigh", "name": "Extra" }
                    ]
                }
            ]
        });

        let catalog = parse_antigravity_catalog_from_session(&session, true);
        assert_eq!(catalog.connected, vec!["antigravity"]);
        assert_eq!(
            catalog.default.get("antigravity").map(String::as_str),
            Some("gemini-4-neon")
        );
        let provider = catalog.all.first().expect("antigravity provider entry");
        assert_eq!(provider.id, "antigravity");
        assert_eq!(provider.name, "Antigravity");
        assert_eq!(provider.models.len(), 4);

        let neon = provider.models.get("gemini-4-neon").expect("gemini-4-neon");
        assert_eq!(neon.name, "Gemini 4 Neon");
        assert!(neon.variants.contains_key("low"));
        assert!(neon.variants.contains_key("medium"));
        assert!(neon.variants.contains_key("high"));
        assert!(neon.variants.contains_key("xhigh"));
        assert_eq!(neon.variants["xhigh"]["name"], "Extra");

        let opus = provider
            .models
            .get("claude-opus-5-5")
            .expect("claude-opus-5-5");
        assert_eq!(opus.variants.len(), 2);
        assert!(opus.variants.contains_key("low"));
        assert!(opus.variants.contains_key("high"));

        let future = provider
            .models
            .get("brand-new-future-model")
            .expect("auto-detected future model");
        assert!(future.variants.contains_key("max"));

        let gpt = provider
            .models
            .get("gpt-oss-120b-medium")
            .expect("gpt-oss-120b-medium");
        assert!(gpt.variants.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn probes_and_logout_force_file_token_storage_for_isolated_profiles_only() {
        crate::test_support::isolated_env_test!();
        use std::collections::BTreeMap;
        use std::fs;
        use std::os::unix::fs::PermissionsExt as _;

        let _guard = crate::env_lock::lock();
        let previous_home = std::env::var_os("HOME");
        let previous_bin = std::env::var_os("CHARIOX_ANTIGRAVITY_BIN");
        let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        let previous_force = std::env::var_os("AGY_CLI_FORCE_FILE_TOKEN_STORAGE");

        let root = crate::test_support::TestWorktree::new("agy-probe-force-file-storage");
        let home = root.path().join("home");
        let default_gemini = home.join(".gemini");
        let isolated_gemini = root.path().join("copied-profile");
        let log_file = root.path().join("invocations.log");
        fs::create_dir_all(&default_gemini).unwrap();
        fs::create_dir_all(&isolated_gemini).unwrap();

        let fake_cli = root.path().join("fake-agy-probe");
        let script = format!(
            r#"#!/bin/sh
LOG="{log}"
IFS= read -r _ || exit 1
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"agentInfo":{{"version":"1.5.24"}}}}}}'
IFS= read -r req || exit 1
case "$req" in
  *'"method":"logout"'*)
    printf 'logout:%s:%s\n' "$GEMINI_HOME" "${{AGY_CLI_FORCE_FILE_TOKEN_STORAGE:-unset}}" >> "$LOG"
    printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{}}}}'
    ;;
  *)
    printf 'session:%s:%s\n' "$GEMINI_HOME" "${{AGY_CLI_FORCE_FILE_TOKEN_STORAGE:-unset}}" >> "$LOG"
    printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s1","models":{{"currentModelId":"gemini-4-carbon","availableModels":[{{"modelId":"gemini-4-carbon","name":"Gemini 4 Carbon"}}]}}}}}}'
    ;;
esac
"#,
            log = log_file.display()
        );
        fs::write(&fake_cli, script).unwrap();
        fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o700)).unwrap();

        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &fake_cli);
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        std::env::remove_var("AGY_CLI_FORCE_FILE_TOKEN_STORAGE");

        let isolated_env = BTreeMap::from([(
            super::ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
            isolated_gemini.display().to_string(),
        )]);
        let default_env = BTreeMap::from([(
            super::ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
            default_gemini.display().to_string(),
        )]);

        super::invalidate_antigravity_account_catalog("test-owner", "isolated-probe");
        let status = super::antigravity_auth_status("test-owner", "isolated-probe", &isolated_env)
            .expect("isolated auth status probe should succeed");
        assert_eq!(status.auth_state, "authenticated");

        super::invalidate_antigravity_account_catalog("test-owner", "isolated-probe");
        let catalog =
            super::antigravity_provider_catalog("test-owner", "isolated-probe", &isolated_env);
        assert_eq!(catalog.connected, vec!["antigravity"]);

        super::logout_antigravity("test-owner", "isolated-probe", &isolated_env)
            .expect("isolated logout should succeed");

        super::invalidate_antigravity_account_catalog("test-owner", "default-probe");
        let default_status =
            super::antigravity_auth_status("test-owner", "default-probe", &default_env)
                .expect("default auth status probe should succeed");
        assert_eq!(default_status.auth_state, "authenticated");

        super::logout_antigravity("test-owner", "default-probe", &default_env)
            .expect("default logout should succeed");

        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match previous_bin {
            Some(value) => std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", value),
            None => std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN"),
        }
        match previous_isolation {
            Some(value) => std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", value),
            None => std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
        }
        match previous_force {
            Some(value) => std::env::set_var("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", value),
            None => std::env::remove_var("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"),
        }

        let recorded: Vec<String> = fs::read_to_string(&log_file)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            recorded,
            vec![
                format!("session:{}:1", isolated_gemini.display()),
                format!("session:{}:1", isolated_gemini.display()),
                format!("logout:{}:1", isolated_gemini.display()),
                format!("session:{}:unset", default_gemini.display()),
                format!("logout:{}:unset", default_gemini.display()),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn antigravity_provider_catalog_cached_spawns_cli_once_and_reuses_cache() {
        crate::test_support::isolated_env_test!();
        use std::collections::BTreeMap;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let temp = crate::test_support::TestTempDir::new("antigravity-catalog-cached-spawn");
        let state_root = temp.path().join("state");
        let home = temp.path().join("home");
        let gemini_dir = temp.path().join("gemini-profile");
        let app_data = gemini_dir.join(super::super::ANTIGRAVITY_APP_DATA_DIR_NAME);
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&app_data).unwrap();
        let token_path = app_data.join("antigravity-oauth-token");
        fs::write(&token_path, "token-v1").unwrap();

        let log_file = temp.path().join("spawn.log");
        let fake_cli = temp.path().join("fake-agy.sh");
        let script = format!(
            r#"#!/bin/sh
LOG={log:?}
read -r init_line
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{}}}}'
read -r second_line
printf 'spawn\n' >> "$LOG"
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s1","models":{{"currentModelId":"gemini-4-carbon","availableModels":[{{"modelId":"gemini-4-carbon","name":"Gemini 4 Carbon"}}]}}}}}}'
"#,
            log = log_file.display()
        );
        fs::write(&fake_cli, script).unwrap();
        fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o700)).unwrap();

        let previous_home = std::env::var_os("HOME");
        let previous_bin = std::env::var_os("CHARIOX_ANTIGRAVITY_BIN");
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &fake_cli);

        let env = BTreeMap::from([(
            super::ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
            gemini_dir.display().to_string(),
        )]);

        super::invalidate_antigravity_account_catalog("cache-owner", "cached-profile");
        let first = super::antigravity_provider_catalog_cached(
            &state_root,
            "cache-owner",
            "cached-profile",
            &env,
        );
        let second = super::antigravity_provider_catalog_cached(
            &state_root,
            "cache-owner",
            "cached-profile",
            &env,
        );
        // Simulate kernel restart (memory cleared, disk retained).
        super::shutdown_antigravity_account_catalogs();
        let third = super::antigravity_provider_catalog_cached(
            &state_root,
            "cache-owner",
            "cached-profile",
            &env,
        );
        // Mutating token stamp must trigger a second spawn.
        fs::write(&token_path, "token-v2-longer").unwrap();
        let fourth = super::antigravity_provider_catalog_cached(
            &state_root,
            "cache-owner",
            "cached-profile",
            &env,
        );
        // Explicit invalidation must trigger a third spawn.
        super::invalidate_antigravity_account_catalog("cache-owner", "cached-profile");
        let fifth = super::antigravity_provider_catalog_cached(
            &state_root,
            "cache-owner",
            "cached-profile",
            &env,
        );
        super::invalidate_antigravity_account_catalog("cache-owner", "cached-profile");

        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match previous_bin {
            Some(value) => std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", value),
            None => std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN"),
        }

        for catalog in [&first, &second, &third, &fourth, &fifth] {
            assert_eq!(catalog.connected, vec!["antigravity"]);
            assert_eq!(
                catalog.default.get("antigravity").map(String::as_str),
                Some("gemini-4-carbon")
            );
        }
        let spawn_count = fs::read_to_string(&log_file).unwrap().lines().count();
        assert_eq!(
            spawn_count, 3,
            "expected 1 initial + 1 token change + 1 invalidation"
        );
    }

    #[test]
    fn row1150_extract_antigravity_authenticated_email_parses_official_acp_log_lines() {
        let log = "\
I1221 07:10:14.887598       1 server_oauth.go:221] applyAuthResult: email=first@gmail.com, authMethod=consumer, quotaProject=\n\
I1221 07:10:15.100000       1 server_oauth.go:221] applyAuthResult: email=alice@gmail.com, authMethod=consumer, quotaProject=\n\
I1221 07:10:15.100004       1 server_oauth.go:226] OAuth: authenticated successfully as alice@gmail.com\n";
        assert_eq!(
            super::extract_antigravity_authenticated_email(log).as_deref(),
            Some("alice@gmail.com")
        );
        assert_eq!(
            super::extract_antigravity_authenticated_email(
                "I1221 07:10:15.100000 1 server_oauth.go:221] applyAuthResult: email=, authMethod=consumer, quotaProject=\n"
            ),
            None
        );
        assert_eq!(
            super::extract_antigravity_authenticated_email(
                "I1221 07:10:15.100004 1 server_oauth.go:226] OAuth: authenticated successfully as not-an-email\n"
            ),
            None
        );
    }
}
