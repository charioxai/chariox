//! Per-run Antigravity hook directory for mid-turn steering (`PreInvocation`,
//! `PostInvocation`, and `Stop` hooks loaded via `agy acp --add-dir`).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::json;

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::ProviderLaunchResult;

pub const ANTIGRAVITY_STEER_HOOK_DIR_ENV: &str = "CHARIOX_ANTIGRAVITY_STEER_HOOK_DIR";
pub const ANTIGRAVITY_STEER_HOOK_PREFIX: &str = "chariox-antigravity-steer-";
const HOOK_SCRIPT_NAME: &str = "chariox-steer-hook.mjs";
const PENDING_DIR_NAME: &str = "pending";
const CLAIMED_DIR_NAME: &str = "claimed";
const TAKEN_DIR_NAME: &str = "taken";
const CONTINUATION_DIR_NAME: &str = "continuation";
const STOP_ALLOWED_FILE_NAME: &str = "stop-allowed";
const CONTINUATION_PAUSED_FILE_NAME: &str = "continuation-paused";
const BOUNCE_ON_PAUSE_FILE_NAME: &str = "bounce-on-pause";
const CONTINUATION_BOUNCE_USED_FILE_NAME: &str = "continuation-bounce-used";
const YIELD_REQUESTED_FILE_NAME: &str = "yield-requested";
const REAL_BG_ACTIVE_FILE_NAME: &str = "real-bg-active";

fn active_steer_channels() -> &'static Mutex<BTreeMap<String, PathBuf>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<String, PathBuf>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn preserved_steer_hook_dirs() -> &'static Mutex<BTreeMap<String, PathBuf>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<String, PathBuf>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Returns the live or preserved (post-teardown with unreconciled receipts) steer hook directory
/// for `provider_run_id`, covering hot-reload adopted runs whose `RuntimeProviderRun` environment
/// still carries the pre-handover path.
pub fn steer_hook_dir_for_run(provider_run_id: &str) -> Option<PathBuf> {
    if let Some(root) = active_steer_channels()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(provider_run_id)
        .cloned()
    {
        return Some(root);
    }
    preserved_steer_hook_dirs()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(provider_run_id)
        .cloned()
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Deterministic test hook run right after `enqueue_steer_with_pause_fence` renames its
    /// pending steer file into `pending/` and right before its post-write Dekker fence checks.
    pub static AFTER_STEER_PUBLISH_BEFORE_FENCE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        Default::default();
}

/// Records that `chariox.events.yield` succeeded on `provider_run_id` so a non-final Antigravity
/// `Stop` bounces once (unless real background work is active) instead of parking indefinitely.
pub fn note_antigravity_yield_requested(provider_run_id: &str) {
    let root = active_steer_channels()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(provider_run_id)
        .cloned();
    let Some(root) = root else {
        return;
    };
    let _ = fs::write(root.join(YIELD_REQUESTED_FILE_NAME), b"1");
    let bounce_path = root.join(BOUNCE_ON_PAUSE_FILE_NAME);
    if !root.join(REAL_BG_ACTIVE_FILE_NAME).exists()
        && !root.join(CONTINUATION_BOUNCE_USED_FILE_NAME).exists()
        && !bounce_path.exists()
    {
        let _ = fs::write(bounce_path, b"yield");
    }
}
/// A real final `Stop` delivers the JSON-RPC `session/prompt` response in milliseconds;
/// a fence that sits longer than the idle-settle grace while a steer arrives directly
/// came from an earlier mid-turn `Stop`. Kept slightly above `DEFAULT_ANTIGRAVITY_IDLE_SETTLE_GRACE`
/// (5 s) so steers racing the idle-settle boundary queue cleanly instead of deleting the fence.
const STOP_ALLOWED_STALE_AFTER: Duration = Duration::from_secs(8);

pub struct AntigravitySteerHookRoot {
    path: PathBuf,
    cleanup_on_drop: bool,
}

impl AntigravitySteerHookRoot {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn persist_for_launch(&mut self) {
        self.cleanup_on_drop = false;
    }
}

impl Drop for AntigravitySteerHookRoot {
    fn drop(&mut self) {
        if self.cleanup_on_drop {
            cleanup_antigravity_steer_hook_dir(&self.path);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnclaimedAntigravitySteer {
    pub user_message: String,
    pub system_message: Option<String>,
    pub prompt_id: Option<String>,
}

#[derive(Debug)]
pub struct AntigravitySteerChannel {
    provider_run_id: String,
    root: PathBuf,
    owned: bool,
    next_sequence: u64,
}

impl AntigravitySteerChannel {
    pub fn from_env(provider_run_id: &str, env: &BTreeMap<String, String>) -> Option<Self> {
        let dir = env
            .get(ANTIGRAVITY_STEER_HOOK_DIR_ENV)
            .map(String::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        let root = PathBuf::from(dir);
        let owned = is_managed_steer_hook_dir(&root);
        active_steer_channels()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(provider_run_id.to_string(), root.clone());
        Some(Self {
            provider_run_id: provider_run_id.to_string(),
            root,
            owned,
            next_sequence: 0,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn provider_run_id(&self) -> &str {
        &self.provider_run_id
    }

    #[cfg(unix)]
    pub fn next_sequence(&self) -> u64 {
        self.next_sequence
    }

    #[cfg(unix)]
    pub fn adopt(provider_run_id: &str, root: PathBuf, next_sequence: u64) -> Self {
        let owned = is_managed_steer_hook_dir(&root);
        active_steer_channels()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(provider_run_id.to_string(), root.clone());
        Self {
            provider_run_id: provider_run_id.to_string(),
            root,
            owned,
            next_sequence,
        }
    }

    pub fn begin_turn(&mut self) {
        self.discard_pending_steers();
        self.clear_stop_allowed();
        self.clear_continuation_paused();
        self.clear_turn_pause_markers();
    }

    pub fn clear_turn_pause_markers(&self) {
        let _ = fs::remove_file(self.bounce_on_pause_path());
        let _ = fs::remove_file(self.continuation_bounce_used_path());
        let _ = fs::remove_file(self.yield_requested_path());
        let _ = fs::remove_file(self.real_bg_active_path());
    }

    pub fn set_pause_policy(&self, has_real_background: bool, bounce_mode: Option<&str>) {
        let real_bg_path = self.real_bg_active_path();
        if has_real_background {
            let _ = fs::write(&real_bg_path, b"1");
        } else {
            let _ = fs::remove_file(&real_bg_path);
        }
        let bounce_path = self.bounce_on_pause_path();
        if let Some(mode) = bounce_mode
            .filter(|_| !has_real_background && !self.continuation_bounce_used_path().exists())
        {
            let _ = fs::write(&bounce_path, mode.as_bytes());
        } else {
            let _ = fs::remove_file(&bounce_path);
        }
    }

    pub fn continuation_paused_forbids_continue(&self) -> bool {
        fs::read_to_string(self.continuation_paused_path())
            .is_ok_and(|content| content.trim() == "no-continue")
    }

    pub fn yield_requested(&self) -> bool {
        self.yield_requested_path().exists()
    }

    pub fn clear_stop_allowed(&self) {
        let _ = fs::remove_file(self.stop_allowed_path());
    }

    pub fn clear_continuation_paused(&self) {
        let _ = fs::remove_file(self.continuation_paused_path());
    }

    pub fn stop_allowed_age(&self) -> Option<Duration> {
        let metadata = fs::metadata(self.stop_allowed_path()).ok()?;
        let modified = metadata.modified().ok()?;
        Some(modified.elapsed().unwrap_or(Duration::ZERO))
    }

    pub fn continuation_paused_age(&self) -> Option<Duration> {
        let metadata = fs::metadata(self.continuation_paused_path()).ok()?;
        let modified = metadata.modified().ok()?;
        Some(modified.elapsed().unwrap_or(Duration::ZERO))
    }

    /// Atomically pulls back any unclaimed `pending/*.json` steers without touching `claimed/`
    /// so an in-flight hook that already renamed a file into `claimed/` can still read it.
    pub fn discard_pending_steers(&self) -> usize {
        self.take_unclaimed_steers().len()
    }

    /// Removes leftover files from `claimed/` only after the child process (and its hooks)
    /// have been stopped.
    pub fn clear_claimed_dir_after_child_exit(&self) {
        clear_directory_files(&self.claimed_dir());
    }

    /// Persists continuation steer prompt IDs on disk beside `taken/` once real progress or clean
    /// completion lands, so a crash or handover before `ClaimSteer` commits does not duplicate them.
    pub fn record_continuation_steers(&self, prompt_ids: &[String]) {
        if prompt_ids.is_empty() {
            return;
        }
        let dir = self.continuation_dir();
        if !dir.is_dir()
            && create_private_dir(&dir, "prepare antigravity continuation dir").is_err()
        {
            return;
        }
        for (idx, prompt_id) in prompt_ids.iter().enumerate() {
            let trimmed = prompt_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            let payload = json!({ "promptId": trimmed });
            let Ok(serialized) = serde_json::to_vec(&payload) else {
                continue;
            };
            let file_name = format!("{idx:04}-{:08x}.json", rand::random::<u32>());
            let tmp = dir.join(format!(".tmp-{file_name}"));
            let dst = dir.join(&file_name);
            if write_private_file(&tmp, &serialized, "antigravity_continuation_write").is_ok()
                && fs::rename(&tmp, &dst).is_err()
            {
                let _ = fs::remove_file(&tmp);
            }
        }
    }

    /// Reads positive claim receipts written by `steer_hook.mjs` into `taken/` or persisted in
    /// `continuation/` after real continuation progress. Non-destructive: files remain on disk
    /// until `remove_claimed_steer_receipts` runs after durable SQLite commit.
    pub fn take_claimed_steer_prompt_ids(&self) -> Vec<String> {
        read_claimed_steer_prompt_ids(&self.root)
    }

    pub fn take_unclaimed_steers(&self) -> Vec<UnclaimedAntigravitySteer> {
        let pending_dir = self.pending_dir();
        let Ok(entries) = fs::read_dir(&pending_dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".json") && !name.starts_with('.'))
            .collect();
        names.sort();

        let claimed_dir = self.claimed_dir();
        let mut unclaimed = Vec::new();
        for name in names {
            let src = pending_dir.join(&name);
            let claimed = claimed_dir.join(format!(
                "{name}.kernel-{}-{:08x}",
                std::process::id(),
                rand::random::<u32>()
            ));
            if fs::rename(&src, &claimed).is_err() {
                continue;
            }
            if let Ok(raw) = fs::read(&claimed) {
                if let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&raw) {
                    let user_message = parsed
                        .get("userMessage")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let system_message = parsed
                        .get("systemMessage")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    let prompt_id = parsed
                        .get("promptId")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    unclaimed.push(UnclaimedAntigravitySteer {
                        user_message,
                        system_message,
                        prompt_id,
                    });
                }
            }
            let _ = fs::remove_file(&claimed);
        }
        unclaimed
    }

    pub fn enqueue_steer(
        &mut self,
        provider_run_id: &str,
        envelope: &PromptEnvelope,
        attachment_root: Option<&Path>,
    ) -> Result<(), DaemonError> {
        self.enqueue_steer_with_pause_fence(provider_run_id, envelope, attachment_root, false)
    }

    pub fn enqueue_steer_with_pause_fence(
        &mut self,
        provider_run_id: &str,
        envelope: &PromptEnvelope,
        attachment_root: Option<&Path>,
        reject_on_continuation_paused: bool,
    ) -> Result<(), DaemonError> {
        let (user_message, system_message) =
            format_steer_payload(provider_run_id, envelope, attachment_root)?;
        let pending_dir = self.pending_dir();
        if !pending_dir.is_dir() {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: provider_run_id.to_string(),
                operation: "antigravity_steer",
                message: "Antigravity steering hook directory is unavailable".to_string(),
            }
            .steer_not_submitted(true));
        }

        let stop_allowed = self.stop_allowed_path();
        if is_fresh_stop_allowed(provider_run_id, &stop_allowed) {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: provider_run_id.to_string(),
                operation: "antigravity_steer",
                message: "active Antigravity turn is already settling before steering delivery"
                    .to_string(),
            }
            .steer_not_submitted(true));
        }

        let continuation_paused = self.continuation_paused_path();
        if (reject_on_continuation_paused && continuation_paused.exists())
            || self.continuation_paused_forbids_continue()
        {
            return Err(DaemonError::SteeredTurnEnded {
                provider_run_id: provider_run_id.to_string(),
                provider: "Antigravity",
            }
            .steer_not_submitted(true));
        }

        let seq = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        let payload = json!({
            "userMessage": user_message,
            "systemMessage": system_message,
            "promptId": envelope.prompt_id,
        });
        let serialized = serde_json::to_vec(&payload).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "antigravity_steer_serialize",
                message: error.to_string(),
            }
            .steer_not_submitted(true)
        })?;

        let temp_path = pending_dir.join(format!(".tmp-{seq:020}-{:08x}", rand::random::<u32>()));
        let final_path = pending_dir.join(format!("{seq:020}.json"));
        write_private_file(&temp_path, &serialized, "antigravity_steer_write")
            .map_err(|error| error.steer_not_submitted(true))?;
        if let Err(error) = fs::rename(&temp_path, &final_path) {
            let _ = fs::remove_file(&temp_path);
            return Err(DaemonError::LocalTransport {
                operation: "antigravity_steer_publish",
                message: error.to_string(),
            }
            .steer_not_submitted(true));
        }

        #[cfg(any(test, feature = "test-support"))]
        AFTER_STEER_PUBLISH_BEFORE_FENCE.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });

        // Dekker fence (Row 3051): when this turn is a timer-only pause candidate (or Stop
        // published `continuation-paused` with `no-continue`), try to retract our pending file
        // if `continuation-paused` appeared concurrently. Retraction succeeding means Stop did
        // not claim it so the caller starts a new turn; NotFound means Stop already claimed it
        // and continued the running turn.
        if (reject_on_continuation_paused && continuation_paused.exists())
            || self.continuation_paused_forbids_continue()
        {
            match fs::remove_file(&final_path) {
                Ok(()) => {
                    return Err(DaemonError::SteeredTurnEnded {
                        provider_run_id: provider_run_id.to_string(),
                        provider: "Antigravity",
                    }
                    .steer_not_submitted(true));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) => {}
            }
        }

        // Dekker fence: if a final Stop published stop-allowed concurrently, try to retract our
        // file. Retraction succeeding means Stop did not claim it; NotFound means Stop already
        // claimed it. Mid-turn `continuation-paused` for real background work is allowed so
        // `PreInvocation` / `Stop` / unclaimed-steer continuation claims `pending/` as soon as
        // the background command finishes.
        if is_fresh_stop_allowed(provider_run_id, &stop_allowed) {
            match fs::remove_file(&final_path) {
                Ok(()) => {
                    return Err(DaemonError::ProviderProtocol {
                        provider_run_id: provider_run_id.to_string(),
                        operation: "antigravity_steer",
                        message:
                            "active Antigravity turn settled before steering could be injected"
                                .to_string(),
                    }
                    .steer_not_submitted(true));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {}
            }
        }

        Ok(())
    }

    fn pending_dir(&self) -> PathBuf {
        self.root.join(PENDING_DIR_NAME)
    }

    fn claimed_dir(&self) -> PathBuf {
        self.root.join(CLAIMED_DIR_NAME)
    }

    fn continuation_dir(&self) -> PathBuf {
        self.root.join(CONTINUATION_DIR_NAME)
    }

    fn stop_allowed_path(&self) -> PathBuf {
        self.root.join(STOP_ALLOWED_FILE_NAME)
    }

    fn continuation_paused_path(&self) -> PathBuf {
        self.root.join(CONTINUATION_PAUSED_FILE_NAME)
    }

    fn bounce_on_pause_path(&self) -> PathBuf {
        self.root.join(BOUNCE_ON_PAUSE_FILE_NAME)
    }

    fn continuation_bounce_used_path(&self) -> PathBuf {
        self.root.join(CONTINUATION_BOUNCE_USED_FILE_NAME)
    }

    fn yield_requested_path(&self) -> PathBuf {
        self.root.join(YIELD_REQUESTED_FILE_NAME)
    }

    fn real_bg_active_path(&self) -> PathBuf {
        self.root.join(REAL_BG_ACTIVE_FILE_NAME)
    }
}

impl Drop for AntigravitySteerChannel {
    fn drop(&mut self) {
        let mut registry = active_steer_channels()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if registry.get(&self.provider_run_id) == Some(&self.root) {
            registry.remove(&self.provider_run_id);
        }
        drop(registry);
        if self.owned && read_claimed_steer_prompt_ids(&self.root).is_empty() {
            cleanup_antigravity_steer_hook_dir(&self.root);
        } else if !read_claimed_steer_prompt_ids(&self.root).is_empty() {
            preserved_steer_hook_dirs()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(self.provider_run_id.clone(), self.root.clone());
        }
    }
}

/// Reads all steer `promptId`s positively recorded in `taken/*.json` or `continuation/*.json`.
pub fn read_claimed_steer_prompt_ids(root: &Path) -> Vec<String> {
    let mut prompt_ids = Vec::new();
    for dir in [root.join(TAKEN_DIR_NAME), root.join(CONTINUATION_DIR_NAME)] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".json") && !name.starts_with('.'))
            .collect();
        names.sort();
        for name in names {
            let path = dir.join(&name);
            let Ok(raw) = fs::read(&path) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&raw) else {
                continue;
            };
            if let Some(prompt_id) = parsed
                .get("promptId")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                if !prompt_ids.iter().any(|existing| existing == prompt_id) {
                    prompt_ids.push(prompt_id.to_string());
                }
            }
        }
    }
    prompt_ids
}

/// Removes `taken/*.json` and `continuation/*.json` receipt files for prompt IDs whose durable
/// `ClaimSteer` / `record_provider_claimed_steers` commit has already succeeded.
pub fn remove_claimed_steer_receipts(root: &Path, prompt_ids: &[String]) {
    if prompt_ids.is_empty() {
        return;
    }
    for dir in [root.join(TAKEN_DIR_NAME), root.join(CONTINUATION_DIR_NAME)] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.ends_with(".json") || name.starts_with('.') {
                continue;
            }
            let path = dir.join(&name);
            let Ok(raw) = fs::read(&path) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&raw) else {
                continue;
            };
            if parsed
                .get("promptId")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .is_some_and(|id| prompt_ids.iter().any(|target| target == id))
            {
                let _ = fs::remove_file(&path);
            }
        }
    }
    let channel_still_active = active_steer_channels()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .any(|active_root| active_root == root);
    if !channel_still_active && read_claimed_steer_prompt_ids(root).is_empty() {
        preserved_steer_hook_dirs()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, preserved_root| preserved_root != root);
        cleanup_antigravity_steer_hook_dir(root);
    }
}

pub fn attach_antigravity_steer_hooks(
    launch: &mut ProviderLaunchResult,
) -> Result<Option<AntigravitySteerHookRoot>, DaemonError> {
    if launch.pty_program.is_none() {
        return Ok(None);
    }
    let root = create_antigravity_steer_hook_root()?;
    let root_text = root.path().display().to_string();
    launch
        .pty_args
        .extend(["--add-dir".to_string(), root_text.clone()]);
    launch
        .pty_env
        .insert(ANTIGRAVITY_STEER_HOOK_DIR_ENV.to_string(), root_text);
    Ok(Some(root))
}

pub fn create_antigravity_steer_hook_root() -> Result<AntigravitySteerHookRoot, DaemonError> {
    let root_path = allocate_private_root()?;
    let root = AntigravitySteerHookRoot {
        path: root_path,
        cleanup_on_drop: true,
    };
    let agents_dir = root.path().join(".agents");
    create_private_dir(&agents_dir, "prepare antigravity steer hooks dir")?;
    create_private_dir(
        &root.path().join(PENDING_DIR_NAME),
        "prepare antigravity steer pending dir",
    )?;
    create_private_dir(
        &root.path().join(CLAIMED_DIR_NAME),
        "prepare antigravity steer claimed dir",
    )?;
    create_private_dir(
        &root.path().join(TAKEN_DIR_NAME),
        "prepare antigravity steer taken dir",
    )?;
    create_private_dir(
        &root.path().join(CONTINUATION_DIR_NAME),
        "prepare antigravity steer continuation dir",
    )?;

    write_private_file(
        &agents_dir.join(HOOK_SCRIPT_NAME),
        include_str!("steer_hook.mjs").as_bytes(),
        "prepare antigravity steer hook script",
    )?;

    let hooks_config = json!({
        "chariox-steer": {
            "PreInvocation": [
                {
                    "type": "command",
                    "command": format!("node ./{HOOK_SCRIPT_NAME}"),
                    "timeout": 10
                }
            ],
            "PostInvocation": [
                {
                    "type": "command",
                    "command": format!("node ./{HOOK_SCRIPT_NAME}"),
                    "timeout": 10
                }
            ],
            "Stop": [
                {
                    "type": "command",
                    "command": format!("node ./{HOOK_SCRIPT_NAME}"),
                    "timeout": 10
                }
            ]
        }
    });
    let hooks_json =
        serde_json::to_vec_pretty(&hooks_config).map_err(|error| DaemonError::LocalTransport {
            operation: "prepare antigravity steer hooks config",
            message: error.to_string(),
        })?;
    write_private_file(
        &agents_dir.join("hooks.json"),
        &hooks_json,
        "prepare antigravity steer hooks config",
    )?;

    Ok(root)
}

fn clear_json_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn cleanup_antigravity_steer_hook_dir(root: &Path) {
    if !is_managed_steer_hook_dir(root) {
        return;
    }
    if !read_claimed_steer_prompt_ids(root).is_empty() {
        clear_json_files(&root.join(PENDING_DIR_NAME));
        clear_json_files(&root.join(CLAIMED_DIR_NAME));
        return;
    }
    let _ = fs::remove_dir_all(root);
}

pub fn is_managed_steer_hook_dir(root: &Path) -> bool {
    let temp_dir = std::env::temp_dir();
    let canonical_temp = fs::canonicalize(&temp_dir).ok();
    let parent_matches = root.parent().is_some_and(|parent| {
        parent == temp_dir.as_path()
            || canonical_temp
                .as_deref()
                .is_some_and(|canonical| parent == canonical)
    });
    parent_matches
        && root
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(ANTIGRAVITY_STEER_HOOK_PREFIX))
}

pub fn strip_antigravity_steer_hook_args(args: &[String]) -> Vec<String> {
    let mut filtered = Vec::with_capacity(args.len());
    let mut idx = 0;
    while idx < args.len() {
        if matches!(args[idx].as_str(), "--add-dir" | "--dir") {
            if let Some(target) = args.get(idx + 1) {
                if is_managed_steer_hook_dir(Path::new(target)) {
                    idx += 2;
                    continue;
                }
            }
        }
        if matches!(args[idx].as_str(), "--bind" | "--ro-bind") {
            if let (Some(src), Some(dst)) = (args.get(idx + 1), args.get(idx + 2)) {
                if is_managed_steer_hook_dir(Path::new(src))
                    || is_managed_steer_hook_dir(Path::new(dst))
                {
                    idx += 3;
                    continue;
                }
            }
        }
        if args[idx] == "--setenv" {
            if let (Some(name), Some(_value)) = (args.get(idx + 1), args.get(idx + 2)) {
                if name == ANTIGRAVITY_STEER_HOOK_DIR_ENV {
                    idx += 3;
                    continue;
                }
            }
        }
        filtered.push(args[idx].clone());
        idx += 1;
    }
    filtered
}

fn allocate_private_root() -> Result<PathBuf, DaemonError> {
    for _ in 0..16 {
        let root = std::env::temp_dir().join(format!(
            "{ANTIGRAVITY_STEER_HOOK_PREFIX}{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let create_result = {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            builder.mode(0o700);
            builder.create(&root)
        };
        match create_result {
            Ok(()) => {
                #[cfg(unix)]
                if let Err(error) = fs::set_permissions(&root, fs::Permissions::from_mode(0o700)) {
                    let _ = fs::remove_dir_all(&root);
                    return Err(DaemonError::LocalTransport {
                        operation: "prepare antigravity steer hook root",
                        message: error.to_string(),
                    });
                }
                return Ok(root);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(DaemonError::LocalTransport {
                    operation: "prepare antigravity steer hook root",
                    message: error.to_string(),
                });
            }
        }
    }
    Err(DaemonError::LocalTransport {
        operation: "prepare antigravity steer hook root",
        message: "failed to allocate a unique Antigravity steer hook directory".to_string(),
    })
}

fn create_private_dir(path: &Path, operation: &'static str) -> Result<(), DaemonError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(path)
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: error.to_string(),
        })
}

fn write_private_file(
    path: &Path,
    bytes: &[u8],
    operation: &'static str,
) -> Result<(), DaemonError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options
        .open(path)
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: error.to_string(),
        })?;
    if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(path);
        return Err(DaemonError::LocalTransport {
            operation,
            message: error.to_string(),
        });
    }
    Ok(())
}

fn clear_directory_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let _ = fs::remove_file(entry.path());
    }
}

fn is_fresh_stop_allowed(provider_run_id: &str, stop_allowed: &Path) -> bool {
    let Ok(metadata) = fs::metadata(stop_allowed) else {
        return false;
    };
    if let Ok(modified) = metadata.modified() {
        if let Ok(age) = modified.elapsed() {
            if age > STOP_ALLOWED_STALE_AFTER {
                crate::logging::warn_with_fields(
                    "daemon.provider.antigravity",
                    "clearing stale Antigravity stop-allowed fence during active turn",
                    json!({
                        "provider_run_id": provider_run_id,
                        "age_ms": age.as_millis() as u64,
                    }),
                );
                let _ = fs::remove_file(stop_allowed);
                return false;
            }
        }
    }
    true
}

fn format_steer_payload(
    provider_run_id: &str,
    envelope: &PromptEnvelope,
    attachment_root: Option<&Path>,
) -> Result<(String, Option<String>), DaemonError> {
    let mut user_sections = Vec::new();
    if !envelope.visible_user_prompt.is_empty() {
        user_sections.push(envelope.visible_user_prompt.clone());
    }

    let mut budget = crate::provider::prompt_attachments::InlineTextBudget::new(attachment_root);
    for attachment in &envelope.attachments {
        if attachment.contents_base64().is_some()
            && (crate::provider::prompt_attachments::is_picture_attachment(attachment)
                || crate::provider::prompt_attachments::is_audio_attachment(attachment))
        {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: provider_run_id.to_string(),
                operation: "antigravity_steer",
                message: "Antigravity mid-turn steering cannot carry binary image or audio attachments; wait for the active turn to settle".to_string(),
            }
            .steer_not_submitted(true));
        }
        let inline_text = budget.take_text(attachment);
        user_sections.push(
            crate::provider::prompt_attachments::format_file_attachment_with_inline_text(
                attachment,
                inline_text.as_deref(),
            ),
        );
    }

    let user_message = user_sections.join("\n\n");
    let turn_context = envelope.hidden_turn_context();
    let system_message = (!turn_context.is_empty()).then(|| turn_context.to_string());
    Ok((user_message, system_message))
}
