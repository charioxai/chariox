//! Shared single-writer editor fencing token for Chariox Apps (Documents, Excalidraw, etc.).
//!
//! Each resource (`resource_id`, e.g. a document ID or `"scene"`) stores its own small CAS-versioned
//! state key (`editor_lease::<resource_id>`) holding its `high_water_epoch` and at most one active
//! time-bounded `(token, epoch)` pair. A single tiny durable counter key (`editor_lease_epoch`)
//! allocates strictly increasing epochs across all fresh acquisitions so deleting and recreating a
//! resource never resets its epoch and leaves zero per-resource tombstones. Unrelated resources
//! never share a table key, and renewals never touch `editor_lease_epoch`.
//!
//! - Acquiring and releasing belong exclusively to human windows (`is_human_window`).
//! - Fresh acquires mint an opaque 128-bit random token and increment `high_water_epoch`, which
//!   never resets on release or expiry.
//! - Renewals extend TTL only on an exact active `(token, epoch == high_water_epoch)` match and
//!   never silently reacquire after expiry or takeover.
//! - Denied acquires return no token, epoch, or holder.
//! - Human writes validate `(token, epoch)` BEFORE content-version CAS in the same atomic
//!   transaction (`verify_write_tx`), and `ManagedStateStore` enforces the expiry deadline again at
//!   SQLite commit time against the transaction's own clock.

use crate::{
    app_types::{ActorKind, AppError, InvocationContext},
    error, state,
};
use serde_json::{json, Value};
use std::{
    collections::hash_map::RandomState,
    future::Future,
    hash::{BuildHasher, Hasher},
    time::{SystemTime, UNIX_EPOCH},
};

pub const KEY_PREFIX: &str = "editor_lease::";
pub const EPOCH_COUNTER_KEY: &str = "editor_lease_epoch";
pub const COMMIT_WINDOW_EXPIRED_CODE: &str = "COMMIT_WINDOW_EXPIRED";
pub const LEASE_TTL_MS: u64 = 15_000;
pub const READONLY_MESSAGE: &str = "View only, open for editing in another window";
const OWNER_ONLY_MESSAGE: &str = "Only the person's open window may do this";
const DEFAULT_ATTEMPTS: usize = 8;

/// Returns the bounded per-resource state key (`editor_lease::<resource_id>`).
pub fn state_key(resource_id: &str) -> Result<String, AppError> {
    check_id("resource_id", resource_id)?;
    Ok(format!("{KEY_PREFIX}{resource_id}"))
}

/// Durable installation-wide monotonic epoch allocator stored under `editor_lease_epoch`.
/// Survives per-resource delete + recreate with zero tombstones; only touched on fresh acquires.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EpochCounter {
    pub high_water_epoch: u64,
    pub version: Option<u64>,
}

impl EpochCounter {
    pub fn from_record(record: Option<state::StateRecord>) -> Result<Self, AppError> {
        match record {
            None => Ok(Self::default()),
            Some(rec) => {
                let value: Value = serde_json::from_str(&rec.value)
                    .map_err(|_| error("INVALID_STATE", "the editor state is damaged"))?;
                let high_water_epoch = value["high_water_epoch"]
                    .as_u64()
                    .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                Ok(Self {
                    high_water_epoch,
                    version: Some(rec.version),
                })
            }
        }
    }

    pub fn check(&self) -> state::Check {
        state::Check {
            key: EPOCH_COUNTER_KEY.to_owned(),
            version: self.version,
        }
    }

    pub fn to_json_string(high_water_epoch: u64) -> String {
        json!({ "high_water_epoch": high_water_epoch }).to_string()
    }
}

/// Fencing token pair carried by a human editor window on renewals, writes, and releases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseToken {
    pub token: String,
    pub epoch: u64,
}

/// Active time-bounded writer token for a single resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveLease {
    pub token: String,
    pub epoch: u64,
    pub expires_at_ms: u64,
    pub request_id: Option<String>,
}

/// Per-resource fencing slot stored under `editor_lease::<resource_id>`. `high_water_epoch` is
/// strictly monotonic and persists across release and expiry so a suspended ex-editor can never
/// overwrite after a successor closes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResourceSlot {
    pub high_water_epoch: u64,
    pub previous_high_water_epoch: u64,
    pub last_request_id: Option<String>,
    pub active: Option<ActiveLease>,
}

impl ResourceSlot {
    pub fn parse(text: &str) -> Result<Self, AppError> {
        let value: Value = serde_json::from_str(text)
            .map_err(|_| error("INVALID_STATE", "the editor state is damaged"))?;
        let high_water_epoch = value["high_water_epoch"]
            .as_u64()
            .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
        let previous_high_water_epoch = match value.get("previous_high_water_epoch") {
            None | Some(Value::Null) => 0,
            Some(v) => v
                .as_u64()
                .filter(|&e| e <= high_water_epoch)
                .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?,
        };
        let last_request_id = match value.get("last_request_id") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let id = v
                    .as_str()
                    .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                check_id("request_id", id)?;
                Some(id.to_owned())
            }
        };
        let active = match &value["active"] {
            Value::Null => None,
            Value::Object(map) => {
                let token = map
                    .get("token")
                    .and_then(Value::as_str)
                    .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                check_id("token", token)?;
                let epoch = map
                    .get("epoch")
                    .and_then(Value::as_u64)
                    .filter(|&e| e >= 1 && e <= high_water_epoch)
                    .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                let expires_at_ms = map
                    .get("expires_at_ms")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                let request_id = match map.get("request_id") {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        let id = v
                            .as_str()
                            .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                        check_id("request_id", id)?;
                        Some(id.to_owned())
                    }
                };
                Some(ActiveLease {
                    token: token.to_owned(),
                    epoch,
                    expires_at_ms,
                    request_id,
                })
            }
            _ => return Err(error("INVALID_STATE", "the editor state is damaged")),
        };
        Ok(Self {
            high_water_epoch,
            previous_high_water_epoch,
            last_request_id,
            active,
        })
    }

    pub fn to_json_string(&self) -> String {
        let active = match &self.active {
            Some(a) => {
                let mut map = serde_json::Map::new();
                map.insert("token".into(), json!(a.token));
                map.insert("epoch".into(), json!(a.epoch));
                map.insert("expires_at_ms".into(), json!(a.expires_at_ms));
                if let Some(ref rid) = a.request_id {
                    map.insert("request_id".into(), json!(rid));
                }
                Value::Object(map)
            }
            None => Value::Null,
        };
        let mut root = serde_json::Map::new();
        root.insert("high_water_epoch".into(), json!(self.high_water_epoch));
        root.insert(
            "previous_high_water_epoch".into(),
            json!(self.previous_high_water_epoch),
        );
        if let Some(ref rid) = self.last_request_id {
            root.insert("last_request_id".into(), json!(rid));
        }
        root.insert("active".into(), active);
        Value::Object(root).to_string()
    }

    pub fn active(&self, now_ms: u64) -> Option<&ActiveLease> {
        self.active
            .as_ref()
            .filter(|active| active.expires_at_ms > now_ms)
    }
}

/// Snapshot of one resource's `editor_lease::<resource_id>` record together with its CAS version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedLease {
    pub resource_id: String,
    pub key: String,
    pub slot: ResourceSlot,
    pub version: Option<u64>,
}

impl LoadedLease {
    pub fn from_record(
        resource_id: &str,
        record: Option<state::StateRecord>,
    ) -> Result<Self, AppError> {
        let key = state_key(resource_id)?;
        let (slot, version) = match record {
            Some(rec) => (ResourceSlot::parse(&rec.value)?, Some(rec.version)),
            None => (ResourceSlot::default(), None),
        };
        Ok(Self {
            resource_id: resource_id.to_owned(),
            key,
            slot,
            version,
        })
    }

    pub fn check(&self) -> state::Check {
        state::Check {
            key: self.key.clone(),
            version: self.version,
        }
    }

    pub fn has_active_lease(&self, now_ms: u64) -> bool {
        self.slot.active(now_ms).is_some()
    }

    pub fn high_water_epoch(&self) -> u64 {
        self.slot.high_water_epoch
    }
}

/// Result of `acquire_editor`. Denied responses intentionally omit token, epoch, and holder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcquireOutcome {
    Acquired {
        token: String,
        epoch: u64,
        previous_high_water_epoch: u64,
        expires_at_ms: u64,
        ttl_ms: u64,
    },
    Denied {
        expires_at_ms: Option<u64>,
        ttl_ms: u64,
    },
}

impl AcquireOutcome {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Acquired {
                token,
                epoch,
                previous_high_water_epoch,
                expires_at_ms,
                ttl_ms,
            } => json!({
                "acquired": true,
                "lease_token": token,
                "lease_epoch": epoch,
                "previous_lease_epoch": previous_high_water_epoch,
                "expires_at_ms": expires_at_ms,
                "ttl_ms": ttl_ms,
            }),
            Self::Denied {
                expires_at_ms,
                ttl_ms,
            } => {
                let mut obj = serde_json::Map::new();
                obj.insert("acquired".into(), json!(false));
                if let Some(exp) = expires_at_ms {
                    obj.insert("expires_at_ms".into(), json!(exp));
                }
                obj.insert("ttl_ms".into(), json!(ttl_ms));
                Value::Object(obj)
            }
        }
    }

    /// Serializes the outcome and attaches the App's current version/revision field (e.g.
    /// `"revision"` for Documents or `"version"` for Excalidraw).
    pub fn to_json_with(&self, extra_field: &str, extra_value: Value) -> Value {
        let mut value = self.to_json();
        if let Some(obj) = value.as_object_mut() {
            obj.insert(extra_field.to_owned(), extra_value);
        }
        value
    }
}

/// Composable plan returned by `plan_acquire`.
#[derive(Clone, Debug)]
pub enum AcquirePlan {
    Commit {
        outcome: AcquireOutcome,
        checks: Vec<state::Check>,
        writes: Vec<state::Write>,
        window: state::CommitWindow,
    },
    Denied(AcquireOutcome),
}

/// Fail-closed check: true only for a human window invocation (never agent, background, or unset).
pub fn is_human_window(ctx: &InvocationContext) -> bool {
    ctx.agent_id.is_none()
        && matches!(
            ctx.actor.as_ref().map(|actor| actor.kind),
            Some(ActorKind::Human)
        )
}

pub fn require_owner(ctx: &InvocationContext) -> Result<(), AppError> {
    if !is_human_window(ctx) {
        return Err(error("OWNER_ONLY", OWNER_ONLY_MESSAGE));
    }
    Ok(())
}

pub fn check_id(label: &str, value: &str) -> Result<(), AppError> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(error("INVALID_ARGUMENT", format!("{label} is not valid")));
    }
    Ok(())
}

fn parse_optional_token_pair(input: &Value) -> Result<Option<LeaseToken>, AppError> {
    let raw_token = input.get("lease_token").filter(|v| !v.is_null());
    let raw_epoch = input.get("lease_epoch").filter(|v| !v.is_null());
    match (raw_token, raw_epoch) {
        (None, None) => Ok(None),
        (Some(_), None) | (None, Some(_)) => Err(error(
            "INVALID_ARGUMENT",
            "editor token and epoch must be provided together",
        )),
        (Some(tok_val), Some(epoch_val)) => {
            let token = tok_val
                .as_str()
                .ok_or_else(|| error("INVALID_ARGUMENT", "editor token must be a string"))?;
            check_id("token", token)?;
            let epoch = epoch_val.as_u64().filter(|&e| e >= 1).ok_or_else(|| {
                error(
                    "INVALID_ARGUMENT",
                    "editor epoch must be a positive integer",
                )
            })?;
            Ok(Some(LeaseToken {
                token: token.to_owned(),
                epoch,
            }))
        }
    }
}

/// Parses optional renewal `(lease_token, lease_epoch)` for `acquire_editor`.
/// Providing only one of the two fields fails with `INVALID_ARGUMENT`.
pub fn parse_acquire_renewal(input: &Value) -> Result<Option<LeaseToken>, AppError> {
    parse_optional_token_pair(input)
}

/// Parses optional client-supplied `request_id` for idempotent fresh acquisition recovery
/// across host reloads while an acquisition reply was still in flight.
pub fn parse_acquire_request_id(input: &Value) -> Result<Option<String>, AppError> {
    match input.get("request_id") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let id = v
                .as_str()
                .ok_or_else(|| error("INVALID_ARGUMENT", "request_id must be a string"))?;
            check_id("request_id", id)?;
            Ok(Some(id.to_owned()))
        }
    }
}

/// Parses required `(lease_token, lease_epoch)` for `release_editor`.
pub fn parse_required_token(input: &Value) -> Result<LeaseToken, AppError> {
    parse_optional_token_pair(input)?
        .ok_or_else(|| error("INVALID_ARGUMENT", "editor token and epoch are required"))
}

/// Parses `(lease_token, lease_epoch)` on a write or delete tool:
/// - Non-human callers: supplying either field fails with `OWNER_ONLY`; omitting both returns `Ok(None)`.
/// - Human callers: omitting both fails with `LEASE_LOST`; supplying only one fails with `INVALID_ARGUMENT`.
pub fn parse_write_token(input: &Value, is_human: bool) -> Result<Option<LeaseToken>, AppError> {
    let has_token = input.get("lease_token").is_some_and(|v| !v.is_null());
    let has_epoch = input.get("lease_epoch").is_some_and(|v| !v.is_null());
    if !is_human {
        if has_token || has_epoch {
            return Err(error("OWNER_ONLY", OWNER_ONLY_MESSAGE));
        }
        return Ok(None);
    }
    match parse_optional_token_pair(input)? {
        Some(pair) => Ok(Some(pair)),
        None => Err(error("LEASE_LOST", READONLY_MESSAGE)),
    }
}

/// Plans a fresh acquire (`renew == None`) or renewal (`renew == Some(pair)`) for one resource
/// without mutating state yet, so callers can combine `(checks, writes)` with App-specific checks.
/// Fresh acquires advance the durable `editor_lease_epoch` counter so deleting and recreating a
/// resource never resets its epoch; renewals touch only `editor_lease::<resource_id>`.
pub fn plan_acquire(
    loaded: &LoadedLease,
    counter: &EpochCounter,
    renew: Option<&LeaseToken>,
    now_ms: u64,
    mint_token: impl FnOnce() -> String,
) -> Result<AcquirePlan, AppError> {
    plan_acquire_with_request(loaded, counter, renew, None, now_ms, mint_token)
}

/// Plans a fresh acquire (`renew == None`) or renewal (`renew == Some(pair)`) for one resource
/// with optional idempotent `request_id` support. Returns the resource-specific
/// `previous_high_water_epoch` atomically so callers can prove no intervening editor acquired
/// this resource even when unrelated resources advanced the shared `EpochCounter`.
pub fn plan_acquire_with_request(
    loaded: &LoadedLease,
    counter: &EpochCounter,
    renew: Option<&LeaseToken>,
    request_id: Option<&str>,
    now_ms: u64,
    mint_token: impl FnOnce() -> String,
) -> Result<AcquirePlan, AppError> {
    if let Some(rid) = request_id {
        check_id("request_id", rid)?;
    }
    let active = loaded.slot.active(now_ms);
    let current_high_water = loaded.slot.high_water_epoch;

    let (
        token,
        epoch,
        prev_high_water,
        next_prev_high_water,
        next_request_id,
        window,
        touches_counter,
    ) = match renew {
        Some(provided) => {
            check_id("token", &provided.token)?;
            match active {
                Some(a)
                    if a.token == provided.token
                        && a.epoch == provided.epoch
                        && a.epoch == current_high_water =>
                {
                    let expires_at_ms = now_ms.saturating_add(LEASE_TTL_MS);
                    let window = state::CommitWindow {
                        not_before_ms: None,
                        before_ms: Some(a.expires_at_ms.min(expires_at_ms)),
                    };
                    (
                        a.token.clone(),
                        a.epoch,
                        loaded.slot.previous_high_water_epoch,
                        loaded.slot.previous_high_water_epoch,
                        a.request_id.clone(),
                        window,
                        false,
                    )
                }
                other => {
                    return Ok(AcquirePlan::Denied(AcquireOutcome::Denied {
                        expires_at_ms: other.map(|a| a.expires_at_ms),
                        ttl_ms: LEASE_TTL_MS,
                    }));
                }
            }
        }
        None => {
            if let Some(a) = active {
                if request_id.is_some() && a.request_id.as_deref() == request_id {
                    let expires_at_ms = now_ms.saturating_add(LEASE_TTL_MS);
                    let window = state::CommitWindow {
                        not_before_ms: None,
                        before_ms: Some(a.expires_at_ms.min(expires_at_ms)),
                    };
                    (
                        a.token.clone(),
                        a.epoch,
                        loaded.slot.previous_high_water_epoch,
                        loaded.slot.previous_high_water_epoch,
                        a.request_id.clone(),
                        window,
                        false,
                    )
                } else {
                    return Ok(AcquirePlan::Denied(AcquireOutcome::Denied {
                        expires_at_ms: Some(a.expires_at_ms),
                        ttl_ms: LEASE_TTL_MS,
                    }));
                }
            } else {
                let next_epoch = counter
                    .high_water_epoch
                    .max(current_high_water)
                    .checked_add(1)
                    .ok_or_else(|| error("INVALID_STATE", "editor epoch overflow"))?;
                let token = mint_token();
                check_id("token", &token)?;
                let expires_at_ms = now_ms.saturating_add(LEASE_TTL_MS);
                let window = state::CommitWindow {
                    not_before_ms: loaded.slot.active.as_ref().map(|a| a.expires_at_ms),
                    before_ms: Some(expires_at_ms),
                };
                let effective_prev = if request_id.is_some()
                    && loaded.slot.last_request_id.as_deref() == request_id
                {
                    loaded.slot.previous_high_water_epoch
                } else {
                    current_high_water
                };
                (
                    token,
                    next_epoch,
                    effective_prev,
                    effective_prev,
                    request_id.map(str::to_owned),
                    window,
                    true,
                )
            }
        }
    };

    let expires_at_ms = now_ms.saturating_add(LEASE_TTL_MS);
    let next_slot = ResourceSlot {
        high_water_epoch: epoch,
        previous_high_water_epoch: next_prev_high_water,
        last_request_id: next_request_id.clone(),
        active: Some(ActiveLease {
            token: token.clone(),
            epoch,
            expires_at_ms,
            request_id: next_request_id,
        }),
    };
    let mut checks = Vec::with_capacity(2);
    let mut writes = Vec::with_capacity(2);
    if touches_counter {
        checks.push(counter.check());
        writes.push(state::Write::Put((
            EPOCH_COUNTER_KEY.to_owned(),
            EpochCounter::to_json_string(epoch),
        )));
    }
    checks.push(loaded.check());
    writes.push(state::Write::Put((
        loaded.key.clone(),
        next_slot.to_json_string(),
    )));
    Ok(AcquirePlan::Commit {
        outcome: AcquireOutcome::Acquired {
            token,
            epoch,
            previous_high_water_epoch: prev_high_water,
            expires_at_ms,
            ttl_ms: LEASE_TTL_MS,
        },
        checks,
        writes,
        window,
    })
}

/// Plans an explicit release for `(token, epoch)`: clears only `active` on exact active match
/// while preserving `high_water_epoch`. Carries a `CommitWindow` requiring the released owner to
/// still be unexpired at commit time. Returns `Ok(None)` when the caller does not hold the active
/// lease.
pub fn plan_release(
    loaded: &LoadedLease,
    provided: &LeaseToken,
    now_ms: u64,
) -> Result<Option<(state::Check, state::Write, state::CommitWindow)>, AppError> {
    check_id("token", &provided.token)?;
    let Some(active) = loaded.slot.active(now_ms) else {
        return Ok(None);
    };
    if active.token != provided.token || active.epoch != provided.epoch {
        return Ok(None);
    }

    let next_slot = ResourceSlot {
        high_water_epoch: loaded.slot.high_water_epoch,
        previous_high_water_epoch: loaded.slot.previous_high_water_epoch,
        last_request_id: None,
        active: None,
    };
    let window = state::CommitWindow {
        not_before_ms: None,
        before_ms: Some(active.expires_at_ms),
    };
    Ok(Some((
        loaded.check(),
        state::Write::Put((loaded.key.clone(), next_slot.to_json_string())),
        window,
    )))
}

/// Validates a human window's fencing token BEFORE content-version CAS and returns
/// `(state::Check, state::Write, state::CommitWindow)` to submit via `state::transact_bounded` /
/// `view::transact_bounded_with_change`. The explicit `CommitWindow` instructs the kernel to
/// enforce the expiry deadline against its own fresh clock immediately before SQLite commit.
pub fn verify_write_tx(
    loaded: &LoadedLease,
    provided: &LeaseToken,
    now_ms: u64,
) -> Result<(state::Check, state::Write, state::CommitWindow), AppError> {
    check_id("token", &provided.token)?;
    let Some(active) = loaded.slot.active(now_ms) else {
        return Err(error("LEASE_LOST", READONLY_MESSAGE));
    };
    if provided.epoch != loaded.slot.high_water_epoch
        || active.epoch != provided.epoch
        || active.token != provided.token
    {
        return Err(error("LEASE_LOST", READONLY_MESSAGE));
    }

    let expires_at_ms = now_ms.saturating_add(LEASE_TTL_MS);
    let next_slot = ResourceSlot {
        high_water_epoch: loaded.slot.high_water_epoch,
        previous_high_water_epoch: loaded.slot.previous_high_water_epoch,
        last_request_id: loaded.slot.last_request_id.clone(),
        active: Some(ActiveLease {
            token: active.token.clone(),
            epoch: active.epoch,
            expires_at_ms,
            request_id: active.request_id.clone(),
        }),
    };
    let window = state::CommitWindow {
        not_before_ms: None,
        before_ms: Some(active.expires_at_ms.min(expires_at_ms)),
    };
    Ok((
        loaded.check(),
        state::Write::Put((loaded.key.clone(), next_slot.to_json_string())),
        window,
    ))
}

/// Validates delete permissions with agent/human parity and returns
/// `(state::Check, Option<state::Write>, state::CommitWindow)`:
/// - Human callers require the active unexpired `(token, epoch == high_water_epoch)` and carry
///   `before_ms = Some(active.expires_at_ms)` so a delayed human delete is refused past expiry.
/// - Agent callers are refused while any window holds an active lease and carry
///   `not_before_ms = Some(expired.expires_at_ms)` when an expired slot was present, so a
///   legitimate agent delete succeeds once expired while a live editor still fences it.
pub fn verify_delete_tx(
    loaded: &LoadedLease,
    provided: Option<&LeaseToken>,
    is_human: bool,
    now_ms: u64,
) -> Result<(state::Check, Option<state::Write>, state::CommitWindow), AppError> {
    let window = if is_human {
        let token = provided.ok_or_else(|| error("LEASE_LOST", READONLY_MESSAGE))?;
        let (_, _, w) = verify_write_tx(loaded, token, now_ms)?;
        w
    } else {
        if loaded.has_active_lease(now_ms) {
            return Err(error("LEASE_LOST", READONLY_MESSAGE));
        }
        state::CommitWindow {
            not_before_ms: loaded.slot.active.as_ref().map(|a| a.expires_at_ms),
            before_ms: None,
        }
    };

    let write = loaded
        .version
        .map(|_| state::Write::Delete(loaded.key.clone()));
    Ok((loaded.check(), write, window))
}

/// Evaluates an explicit `state::CommitWindow` against `commit_now_ms` (matching `ManagedStateStore`,
/// reusable by in-memory test hosts).
pub fn check_commit_window(
    window: state::CommitWindow,
    commit_now_ms: u64,
) -> Result<(), AppError> {
    if window.not_before_ms.is_some_and(|lo| commit_now_ms < lo) {
        return Err(error(
            COMMIT_WINDOW_EXPIRED_CODE,
            "commit window not yet open",
        ));
    }
    if window.before_ms.is_some_and(|hi| commit_now_ms >= hi) {
        return Err(error(
            COMMIT_WINDOW_EXPIRED_CODE,
            "editor token expired before commit",
        ));
    }
    Ok(())
}

/// Injectable backing store, clock, and token generator for both WASI runtime and unit tests.
pub trait LeaseStore {
    fn get(&self, key: &str) -> impl Future<Output = Result<Option<state::StateRecord>, AppError>>;
    fn transact_bounded(
        &self,
        tx: state::Transaction,
        window: state::CommitWindow,
    ) -> impl Future<Output = Result<state::Committed, AppError>>;
    fn now_ms(&self) -> u64;
    fn mint_token(&self) -> String;
}

pub fn default_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 128-bit random hex token seeded from WASI/OS randomness.
pub fn default_mint_token() -> String {
    let hi = RandomState::new().build_hasher().finish();
    let lo = RandomState::new().build_hasher().finish();
    format!("{hi:016x}{lo:016x}")
}

#[derive(Clone, Copy, Default)]
pub struct RuntimeLeaseStore;

impl LeaseStore for RuntimeLeaseStore {
    async fn get(&self, key: &str) -> Result<Option<state::StateRecord>, AppError> {
        state::get(key.to_owned()).await
    }

    async fn transact_bounded(
        &self,
        tx: state::Transaction,
        window: state::CommitWindow,
    ) -> Result<state::Committed, AppError> {
        state::transact_bounded(tx, window).await
    }

    fn now_ms(&self) -> u64 {
        default_now_ms()
    }

    fn mint_token(&self) -> String {
        default_mint_token()
    }
}

pub async fn load<S: LeaseStore>(store: &S, resource_id: &str) -> Result<LoadedLease, AppError> {
    let key = state_key(resource_id)?;
    let record = store.get(&key).await?;
    LoadedLease::from_record(resource_id, record)
}

pub async fn load_epoch_counter<S: LeaseStore>(store: &S) -> Result<EpochCounter, AppError> {
    let record = store.get(EPOCH_COUNTER_KEY).await?;
    EpochCounter::from_record(record)
}

/// Acquires or renews a resource lease with CAS retries using the caller's active App
/// `schema_version` (ideal for single-resource Apps like Excalidraw where the resource always
/// exists). Revalidates ownership against a fresh read and clock on `CONFLICT` or
/// `COMMIT_WINDOW_EXPIRED`.
pub async fn acquire<S: LeaseStore>(
    store: &S,
    schema_version: u32,
    resource_id: &str,
    renew: Option<&LeaseToken>,
) -> Result<AcquireOutcome, AppError> {
    for _ in 0..DEFAULT_ATTEMPTS {
        let loaded = load(store, resource_id).await?;
        let counter = if renew.is_none() {
            load_epoch_counter(store).await?
        } else {
            EpochCounter::default()
        };
        let now_ms = store.now_ms();
        match plan_acquire(&loaded, &counter, renew, now_ms, || store.mint_token())? {
            AcquirePlan::Denied(outcome) => return Ok(outcome),
            AcquirePlan::Commit {
                outcome,
                checks,
                writes,
                window,
            } => {
                match store
                    .transact_bounded(
                        state::Transaction {
                            schema_version,
                            checks,
                            writes,
                            occurrences: vec![],
                            wakes: vec![],
                        },
                        window,
                    )
                    .await
                {
                    Ok(_) => return Ok(outcome),
                    Err(err)
                        if err.code == "CONFLICT" || err.code == COMMIT_WINDOW_EXPIRED_CODE =>
                    {
                        continue;
                    }
                    Err(err) => return Err(err),
                }
            }
        }
    }
    Err(error(
        "CONFLICT",
        "Another change landed at the same time; try again.",
    ))
}

/// Releases a resource lease on exact active `(token, epoch)` match using the caller's active App
/// `schema_version`, while preserving `high_water_epoch`. Revalidates ownership on `CONFLICT` or
/// `COMMIT_WINDOW_EXPIRED`.
pub async fn release<S: LeaseStore>(
    store: &S,
    schema_version: u32,
    resource_id: &str,
    provided: &LeaseToken,
) -> Result<bool, AppError> {
    for _ in 0..DEFAULT_ATTEMPTS {
        let loaded = load(store, resource_id).await?;
        let now_ms = store.now_ms();
        let Some((check, write, window)) = plan_release(&loaded, provided, now_ms)? else {
            return Ok(false);
        };
        match store
            .transact_bounded(
                state::Transaction {
                    schema_version,
                    checks: vec![check],
                    writes: vec![write],
                    occurrences: vec![],
                    wakes: vec![],
                },
                window,
            )
            .await
        {
            Ok(_) => return Ok(true),
            Err(err) if err.code == "CONFLICT" || err.code == COMMIT_WINDOW_EXPIRED_CODE => {
                continue;
            }
            Err(err) => return Err(err),
        }
    }
    Err(error(
        "CONFLICT",
        "Another change landed at the same time; try again.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_types::Actor;
    use futures::executor::block_on;
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
    };

    struct FakeStore {
        records: RefCell<BTreeMap<String, state::StateRecord>>,
        now: Cell<u64>,
        seq: Cell<u64>,
        revision: Cell<u64>,
        expected_schema: u32,
    }

    impl FakeStore {
        fn new(now_ms: u64) -> Self {
            Self::with_schema(now_ms, 0)
        }
        fn with_schema(now_ms: u64, expected_schema: u32) -> Self {
            Self {
                records: RefCell::new(BTreeMap::new()),
                now: Cell::new(now_ms),
                seq: Cell::new(0),
                revision: Cell::new(0),
                expected_schema,
            }
        }
        fn set_now(&self, now_ms: u64) {
            self.now.set(now_ms);
        }
        fn advance_ms(&self, delta: u64) {
            self.now.set(self.now.get().saturating_add(delta));
        }
    }

    impl LeaseStore for FakeStore {
        async fn get(&self, key: &str) -> Result<Option<state::StateRecord>, AppError> {
            Ok(self.records.borrow().get(key).cloned())
        }

        async fn transact_bounded(
            &self,
            tx: state::Transaction,
            window: state::CommitWindow,
        ) -> Result<state::Committed, AppError> {
            if tx.schema_version != self.expected_schema {
                return Err(error("SCHEMA_MISMATCH", "schema mismatch"));
            }
            let mut map = self.records.borrow_mut();
            let commit_now = self.now.get();
            for check in &tx.checks {
                let existing = map.get(&check.key);
                let actual = existing.map(|r| r.version);
                if actual != check.version {
                    return Err(error("CONFLICT", "version mismatch"));
                }
            }
            check_commit_window(window, commit_now)?;
            let next_rev = if tx.writes.is_empty() {
                self.revision.get()
            } else {
                let next = self.revision.get() + 1;
                self.revision.set(next);
                for write in tx.writes {
                    match write {
                        state::Write::Put((key, value)) => {
                            map.insert(
                                key,
                                state::StateRecord {
                                    value,
                                    version: next,
                                },
                            );
                        }
                        state::Write::Delete(key) => {
                            map.remove(&key);
                        }
                    }
                }
                next
            };
            Ok(state::Committed {
                revision: next_rev,
                receipts: vec![],
            })
        }

        fn now_ms(&self) -> u64 {
            self.now.get()
        }

        fn mint_token(&self) -> String {
            let n = self.seq.get() + 1;
            self.seq.set(n);
            format!("tok_{n:04}")
        }
    }

    fn ctx(actor: Option<Actor>, agent_id: Option<&str>) -> InvocationContext {
        InvocationContext {
            deadline_ms: 10_000,
            installation_id: Some("inst-1".into()),
            room_id: None,
            operation_id: Some("op-1".into()),
            agent_id: agent_id.map(str::to_owned),
            task_id: None,
            turn_id: None,
            actor,
        }
    }

    #[test]
    fn owner_only_fails_closed_for_agents_background_and_missing_actor() {
        let human = ctx(
            Some(Actor {
                kind: ActorKind::Human,
                id: "alice".into(),
            }),
            None,
        );
        let agent = ctx(
            Some(Actor {
                kind: ActorKind::Agent,
                id: "bot".into(),
            }),
            Some("bot"),
        );
        let bg = ctx(
            Some(Actor {
                kind: ActorKind::Background,
                id: "cron".into(),
            }),
            None,
        );
        let missing = ctx(None, None);
        assert!(require_owner(&human).is_ok());
        assert_eq!(require_owner(&agent).unwrap_err().code, "OWNER_ONLY");
        assert_eq!(require_owner(&bg).unwrap_err().code, "OWNER_ONLY");
        assert_eq!(require_owner(&missing).unwrap_err().code, "OWNER_ONLY");
    }

    #[test]
    fn fresh_acquire_denial_leaks_nothing_and_epoch_survives_release_and_expiry() {
        // A5: verify non-zero App schema_version (1) works end-to-end in acquire and release.
        let store = FakeStore::with_schema(1_000, 1);
        let first = block_on(acquire(&store, 1, "scene", None)).unwrap();
        let AcquireOutcome::Acquired {
            token: t1,
            epoch: e1,
            expires_at_ms: exp1,
            ..
        } = first
        else {
            panic!("expected first acquire to succeed");
        };
        assert_eq!(e1, 1);
        assert_eq!(exp1, 16_000);

        let denied = block_on(acquire(&store, 1, "scene", None)).unwrap();
        let denied_json = denied.to_json_with("version", json!("7"));
        assert_eq!(denied_json["acquired"], json!(false));
        assert_eq!(denied_json["expires_at_ms"], json!(16_000));
        assert_eq!(denied_json["version"], json!("7"));
        assert!(denied_json.get("lease_token").is_none());
        assert!(denied_json.get("lease_epoch").is_none());
        assert!(denied_json.get("editor").is_none());

        assert!(block_on(release(
            &store,
            1,
            "scene",
            &LeaseToken {
                token: t1.clone(),
                epoch: e1,
            },
        ))
        .unwrap());
        let loaded = block_on(load(&store, "scene")).unwrap();
        assert_eq!(loaded.high_water_epoch(), 1);
        assert!(!loaded.has_active_lease(1_000));

        let second = block_on(acquire(&store, 1, "scene", None)).unwrap();
        let AcquireOutcome::Acquired {
            token: t2,
            epoch: e2,
            ..
        } = second
        else {
            panic!("expected second acquire");
        };
        assert_eq!(e2, 2);
        assert_ne!(t2, t1);

        store.set_now(20_000);
        let expired_renew = block_on(acquire(
            &store,
            1,
            "scene",
            Some(&LeaseToken {
                token: t2.clone(),
                epoch: e2,
            }),
        ))
        .unwrap();
        assert!(matches!(
            expired_renew,
            AcquireOutcome::Denied {
                expires_at_ms: None,
                ..
            }
        ));

        let third = block_on(acquire(&store, 1, "scene", None)).unwrap();
        let AcquireOutcome::Acquired { epoch: e3, .. } = third else {
            panic!("expected third acquire");
        };
        assert_eq!(e3, 3);
    }

    #[test]
    fn suspended_ex_editor_cannot_overwrite_after_successor_closes() {
        let store = FakeStore::new(1_000);
        let AcquireOutcome::Acquired {
            token: t1,
            epoch: e1,
            ..
        } = block_on(acquire(&store, 0, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };

        store.set_now(20_000);
        let AcquireOutcome::Acquired {
            token: t2,
            epoch: e2,
            ..
        } = block_on(acquire(&store, 0, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(e2, 2);
        assert!(block_on(release(
            &store,
            0,
            "doc-a",
            &LeaseToken {
                token: t2,
                epoch: e2,
            },
        ))
        .unwrap());

        let loaded = block_on(load(&store, "doc-a")).unwrap();
        let err = verify_write_tx(
            &loaded,
            &LeaseToken {
                token: t1,
                epoch: e1,
            },
            20_500,
        )
        .unwrap_err();
        assert_eq!(err.code, "LEASE_LOST");
        assert_eq!(err.message, READONLY_MESSAGE);
    }

    #[test]
    fn a1_a3_s1_commit_window_refuses_expired_write_delete_acquire_and_release() {
        let store = FakeStore::new(1_000);

        // A3: fresh acquire planned at t=1_000 (deadline 16_000) delayed to t=16_001 is refused!
        let empty = block_on(load(&store, "scene")).unwrap();
        let counter = block_on(load_epoch_counter(&store)).unwrap();
        let AcquirePlan::Commit {
            checks: acq_checks,
            writes: acq_writes,
            window: acq_win,
            ..
        } = plan_acquire(&empty, &counter, None, 1_000, || "tok_delayed".into()).unwrap()
        else {
            unreachable!();
        };
        store.set_now(16_001);
        let acq_err = block_on(store.transact_bounded(
            state::Transaction {
                schema_version: 0,
                checks: acq_checks,
                writes: acq_writes,
                occurrences: vec![],
                wakes: vec![],
            },
            acq_win,
        ))
        .unwrap_err();
        assert_eq!(acq_err.code, COMMIT_WINDOW_EXPIRED_CODE);

        // Acquire normally at t=1_000 (expires 16_000).
        store.set_now(1_000);
        let AcquireOutcome::Acquired {
            token: t1,
            epoch: e1,
            ..
        } = block_on(acquire(&store, 0, "scene", None)).unwrap()
        else {
            unreachable!();
        };
        let pair = LeaseToken {
            token: t1.clone(),
            epoch: e1,
        };
        let loaded = block_on(load(&store, "scene")).unwrap();

        // S1: delayed write past 16_000 is refused with COMMIT_WINDOW_EXPIRED even with matching version.
        let (w_check, w_write, w_win) = verify_write_tx(&loaded, &pair, 15_700).unwrap();
        store.set_now(16_350);
        assert_eq!(
            block_on(store.transact_bounded(
                state::Transaction {
                    schema_version: 0,
                    checks: vec![w_check],
                    writes: vec![
                        w_write,
                        state::Write::Put(("scene".into(), json!({"rev": 2}).to_string())),
                    ],
                    occurrences: vec![],
                    wakes: vec![],
                },
                w_win,
            ))
            .unwrap_err()
            .code,
            COMMIT_WINDOW_EXPIRED_CODE
        );
        assert!(block_on(store.get("scene")).unwrap().is_none());

        // A1: delayed human delete past 16_000 is refused with COMMIT_WINDOW_EXPIRED!
        let (d_check, d_write, d_win) =
            verify_delete_tx(&loaded, Some(&pair), true, 15_700).unwrap();
        assert_eq!(
            block_on(store.transact_bounded(
                state::Transaction {
                    schema_version: 0,
                    checks: vec![d_check],
                    writes: d_write.into_iter().collect(),
                    occurrences: vec![],
                    wakes: vec![],
                },
                d_win,
            ))
            .unwrap_err()
            .code,
            COMMIT_WINDOW_EXPIRED_CODE
        );

        // A3: delayed standalone release past 16_000 is refused with COMMIT_WINDOW_EXPIRED!
        let (r_check, r_write, r_win) = plan_release(&loaded, &pair, 15_700).unwrap().unwrap();
        assert_eq!(
            block_on(store.transact_bounded(
                state::Transaction {
                    schema_version: 0,
                    checks: vec![r_check],
                    writes: vec![r_write],
                    occurrences: vec![],
                    wakes: vec![],
                },
                r_win,
            ))
            .unwrap_err()
            .code,
            COMMIT_WINDOW_EXPIRED_CODE
        );

        // A1: agent delete after expiry carries not_before_ms = 16_000 and succeeds at 16_350!
        let (ad_check, ad_write, ad_win) = verify_delete_tx(&loaded, None, false, 16_350).unwrap();
        assert_eq!(ad_win.not_before_ms, Some(16_000));
        assert_eq!(ad_win.before_ms, None);
        block_on(store.transact_bounded(
            state::Transaction {
                schema_version: 0,
                checks: vec![ad_check],
                writes: ad_write.into_iter().collect(),
                occurrences: vec![],
                wakes: vec![],
            },
            ad_win,
        ))
        .unwrap();
    }

    #[test]
    fn s3_per_resource_keys_stay_tiny_across_thousands_of_unrelated_resources() {
        let store = FakeStore::new(1_000);
        for i in 0..3_500u64 {
            let id = format!("00000000-0000-4000-8000-{i:012x}");
            let loaded = block_on(load(&store, &id)).unwrap();
            let counter = block_on(load_epoch_counter(&store)).unwrap();
            let AcquirePlan::Commit { writes, .. } =
                plan_acquire(&loaded, &counter, None, 1_000, || format!("tok_{i:06}")).unwrap()
            else {
                panic!("expected commit for {id}");
            };
            assert_eq!(writes.len(), 2);
            let state::Write::Put((ck, cv)) = &writes[0] else {
                panic!("expected counter Put");
            };
            assert_eq!(ck, EPOCH_COUNTER_KEY);
            assert!(cv.len() < 64);
            let state::Write::Put((k, v)) = &writes[1] else {
                panic!("expected slot Put");
            };
            assert_eq!(k, &format!("{KEY_PREFIX}{id}"));
            assert!(
                v.len() < 256,
                "each per-resource value stays tiny ({} bytes), never exhausting 256 KiB",
                v.len()
            );
        }
    }

    #[test]
    fn delete_and_recreate_never_resets_epoch_and_fences_pending_old_save_without_tombstones() {
        let store = FakeStore::new(1_000);
        let AcquireOutcome::Acquired {
            token: tok1,
            epoch: ep1,
            ..
        } = block_on(acquire(&store, 0, "doc-reused", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(ep1, 1);
        let pair1 = LeaseToken {
            token: tok1.clone(),
            epoch: ep1,
        };

        // Window 1 prepares an in-flight save while still holding epoch 1.
        let loaded_before_delete = block_on(load(&store, "doc-reused")).unwrap();
        let (pending_check, pending_write, pending_win) =
            verify_write_tx(&loaded_before_delete, &pair1, 2_000).unwrap();

        // Delete removes `editor_lease::doc-reused` completely (zero per-resource tombstones).
        let (del_check, del_write, del_win) =
            verify_delete_tx(&loaded_before_delete, Some(&pair1), true, 2_500).unwrap();
        block_on(store.transact_bounded(
            state::Transaction {
                schema_version: 0,
                checks: vec![del_check],
                writes: del_write.into_iter().collect(),
                occurrences: vec![],
                wakes: vec![],
            },
            del_win,
        ))
        .unwrap();
        assert!(block_on(store.get("editor_lease::doc-reused"))
            .unwrap()
            .is_none());
        assert_eq!(
            store.records.borrow().keys().cloned().collect::<Vec<_>>(),
            vec![EPOCH_COUNTER_KEY.to_owned()],
            "delete must leave zero per-resource tombstones"
        );

        // Recreate the same resource ID and acquire: epoch MUST advance to 2, never reset to 1.
        store.set_now(3_000);
        let AcquireOutcome::Acquired {
            token: tok2,
            epoch: ep2,
            ..
        } = block_on(acquire(&store, 0, "doc-reused", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(ep2, 2);
        assert_ne!(tok2, tok1);

        // Window 1's pending old save transaction is refused and writes nothing.
        let pending_err = block_on(store.transact_bounded(
            state::Transaction {
                schema_version: 0,
                checks: vec![pending_check],
                writes: vec![
                    pending_write,
                    state::Write::Put(("doc-reused".into(), json!({"body":"stale"}).to_string())),
                ],
                occurrences: vec![],
                wakes: vec![],
            },
            pending_win,
        ))
        .unwrap_err();
        assert_eq!(pending_err.code, "CONFLICT");
        assert!(block_on(store.get("doc-reused")).unwrap().is_none());

        // Re-validating Window 1's old (tok1, epoch 1) against the recreated resource fails with LEASE_LOST,
        // both while Window 2 is active and after Window 2 releases.
        let loaded_recreated = block_on(load(&store, "doc-reused")).unwrap();
        assert_eq!(
            verify_write_tx(&loaded_recreated, &pair1, 3_500)
                .unwrap_err()
                .code,
            "LEASE_LOST"
        );
        assert!(block_on(release(
            &store,
            0,
            "doc-reused",
            &LeaseToken {
                token: tok2,
                epoch: ep2,
            },
        ))
        .unwrap());
        let loaded_released = block_on(load(&store, "doc-reused")).unwrap();
        assert_eq!(loaded_released.high_water_epoch(), 2);
        assert_eq!(
            verify_write_tx(&loaded_released, &pair1, 4_000)
                .unwrap_err()
                .code,
            "LEASE_LOST"
        );

        // Delete and recreate a third time: epoch advances to 3, still zero tombstones.
        let (del2_check, del2_write, del2_win) =
            verify_delete_tx(&loaded_released, None, false, 4_100).unwrap();
        block_on(store.transact_bounded(
            state::Transaction {
                schema_version: 0,
                checks: vec![del2_check],
                writes: del2_write.into_iter().collect(),
                occurrences: vec![],
                wakes: vec![],
            },
            del2_win,
        ))
        .unwrap();
        let AcquireOutcome::Acquired { epoch: ep3, .. } =
            block_on(acquire(&store, 0, "doc-reused", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(ep3, 3);
    }

    #[test]
    fn renewal_and_release_revalidate_ownership_after_commit_window_expired() {
        struct ClockSlipStore<'a> {
            inner: &'a FakeStore,
            slip_to_ms: Cell<Option<u64>>,
        }

        impl LeaseStore for ClockSlipStore<'_> {
            async fn get(&self, key: &str) -> Result<Option<state::StateRecord>, AppError> {
                self.inner.get(key).await
            }
            async fn transact_bounded(
                &self,
                tx: state::Transaction,
                window: state::CommitWindow,
            ) -> Result<state::Committed, AppError> {
                if let Some(target) = self.slip_to_ms.take() {
                    self.inner.set_now(target);
                }
                self.inner.transact_bounded(tx, window).await
            }
            fn now_ms(&self) -> u64 {
                self.inner.now_ms()
            }
            fn mint_token(&self) -> String {
                self.inner.mint_token()
            }
        }

        let store = FakeStore::new(1_000);
        let AcquireOutcome::Acquired {
            token: t1,
            epoch: e1,
            expires_at_ms: exp1,
            ..
        } = block_on(acquire(&store, 0, "scene", None)).unwrap()
        else {
            unreachable!();
        };
        let pair1 = LeaseToken {
            token: t1,
            epoch: e1,
        };

        // Renewal starts at exp1 - 100, clock slips past exp1 before commit -> COMMIT_WINDOW_EXPIRED,
        // retry reloads fresh clock and returns Denied (never silently reacquires).
        store.set_now(exp1 - 100);
        let slip_renew = ClockSlipStore {
            inner: &store,
            slip_to_ms: Cell::new(Some(exp1 + 50)),
        };
        let outcome = block_on(acquire(&slip_renew, 0, "scene", Some(&pair1))).unwrap();
        assert!(matches!(
            outcome,
            AcquireOutcome::Denied {
                expires_at_ms: None,
                ..
            }
        ));

        // Release starts at exp2 - 100, clock slips past exp2 before commit -> COMMIT_WINDOW_EXPIRED,
        // retry reloads fresh clock and returns Ok(false) without disturbing state.
        let AcquireOutcome::Acquired {
            token: t2,
            epoch: e2,
            expires_at_ms: exp2,
            ..
        } = block_on(acquire(&store, 0, "scene", None)).unwrap()
        else {
            unreachable!();
        };
        let pair2 = LeaseToken {
            token: t2,
            epoch: e2,
        };
        store.set_now(exp2 - 100);
        let slip_release = ClockSlipStore {
            inner: &store,
            slip_to_ms: Cell::new(Some(exp2 + 50)),
        };
        assert!(!block_on(release(&slip_release, 0, "scene", &pair2)).unwrap());
    }

    #[test]
    fn parse_token_rejects_partial_pairs_and_agent_lease_args() {
        let err = parse_acquire_renewal(&json!({ "lease_token": "abc" })).unwrap_err();
        assert_eq!(err.code, "INVALID_ARGUMENT");
        assert!(!err.message.to_ascii_lowercase().contains("lease"));
        assert_eq!(
            parse_acquire_renewal(&json!({ "lease_epoch": 1 }))
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            parse_acquire_renewal(&json!({ "lease_token": "abc", "lease_epoch": 0 }))
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            parse_write_token(&json!({ "lease_token": "abc", "lease_epoch": 1 }), false)
                .unwrap_err()
                .code,
            "OWNER_ONLY"
        );
        assert_eq!(
            parse_write_token(&json!({}), true).unwrap_err().code,
            "LEASE_LOST"
        );
        assert_eq!(parse_write_token(&json!({}), false).unwrap(), None);
    }

    #[test]
    fn delete_parity_refuses_both_agent_and_readonly_human_while_active() {
        let store = FakeStore::new(1_000);
        let AcquireOutcome::Acquired {
            token: t1,
            epoch: e1,
            ..
        } = block_on(acquire(&store, 0, "doc-1", None)).unwrap()
        else {
            unreachable!();
        };
        let loaded = block_on(load(&store, "doc-1")).unwrap();

        let agent_err = verify_delete_tx(&loaded, None, false, 2_000).unwrap_err();
        assert_eq!(agent_err.code, "LEASE_LOST");
        assert_eq!(agent_err.message, READONLY_MESSAGE);

        let human_ro_err = verify_delete_tx(&loaded, None, true, 2_000).unwrap_err();
        assert_eq!(human_ro_err.code, "LEASE_LOST");
        assert_eq!(human_ro_err.message, READONLY_MESSAGE);

        let (_check, write, window) = verify_delete_tx(
            &loaded,
            Some(&LeaseToken {
                token: t1.clone(),
                epoch: e1,
            }),
            true,
            2_000,
        )
        .unwrap();
        assert!(matches!(write, Some(state::Write::Delete(k)) if k == "editor_lease::doc-1"));
        assert_eq!(window.before_ms, Some(16_000));

        assert!(block_on(release(
            &store,
            0,
            "doc-1",
            &LeaseToken {
                token: t1,
                epoch: e1,
            },
        ))
        .unwrap());
        let loaded_after = block_on(load(&store, "doc-1")).unwrap();
        assert!(verify_delete_tx(&loaded_after, None, false, 2_500).is_ok());
    }

    #[test]
    fn previous_high_water_epoch_is_per_resource_across_unrelated_acquires_and_detects_same_resource_intervening_editor(
    ) {
        let store = FakeStore::new(1_000);
        // 1. Acquire A at epoch 1.
        let AcquireOutcome::Acquired {
            epoch: a1,
            previous_high_water_epoch: a0,
            ..
        } = block_on(acquire(&store, 0, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(a0, 0);
        assert_eq!(a1, 1);

        // 2. Acquire & release unrelated B at epoch 2.
        let AcquireOutcome::Acquired {
            token: b_tok,
            epoch: b1,
            ..
        } = block_on(acquire(&store, 0, "doc-b", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(b1, 2);
        assert!(block_on(release(
            &store,
            0,
            "doc-b",
            &LeaseToken {
                token: b_tok,
                epoch: b1
            }
        ))
        .unwrap());

        // 3. A expires -> fresh acquire on A gets epoch 3, with previous_high_water_epoch == 1!
        store.advance_ms(LEASE_TTL_MS + 100);
        let AcquireOutcome::Acquired {
            epoch: a2,
            previous_high_water_epoch: prev_a,
            ..
        } = block_on(acquire(&store, 0, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(a2, 3);
        assert_eq!(
            prev_a, a1,
            "unrelated doc-b epoch must not hide that doc-a's previous high-water was still a1"
        );

        // 4. Another window acquires & releases doc-a (epoch 4, zero edits) -> next acquire sees prev == 4 (!= 3).
        store.advance_ms(LEASE_TTL_MS + 100);
        let AcquireOutcome::Acquired {
            token: other_tok,
            epoch: other_ep,
            ..
        } = block_on(acquire(&store, 0, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(other_ep, 4);
        assert!(block_on(release(
            &store,
            0,
            "doc-a",
            &LeaseToken {
                token: other_tok,
                epoch: other_ep
            }
        ))
        .unwrap());

        let AcquireOutcome::Acquired {
            token: a3_tok,
            epoch: a3,
            previous_high_water_epoch: prev_after_other,
            ..
        } = block_on(acquire(&store, 0, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(a3, 5);
        assert_eq!(prev_after_other, other_ep);
        assert_ne!(
            prev_after_other, a2,
            "intervening doc-a editor must advance doc-a's previous_high_water_epoch"
        );
        // Renewing a3 preserves the slot's previous_high_water_epoch (other_ep, not a3).
        let AcquireOutcome::Acquired {
            epoch: a3_renew,
            previous_high_water_epoch: prev_on_renew,
            ..
        } = block_on(acquire(
            &store,
            0,
            "doc-a",
            Some(&LeaseToken {
                token: a3_tok,
                epoch: a3,
            }),
        ))
        .unwrap()
        else {
            unreachable!();
        };
        assert_eq!(a3_renew, a3);
        assert_eq!(prev_on_renew, other_ep);
    }

    #[test]
    fn request_id_idempotently_recovers_unreceived_acquire_while_fencing_different_windows() {
        let store = FakeStore::new(1_000);
        let loaded0 = block_on(load(&store, "doc-a")).unwrap();
        let counter0 = block_on(load_epoch_counter(&store)).unwrap();
        // Acquire initial epoch 1 and expire it.
        let AcquireOutcome::Acquired { epoch: e1, .. } =
            block_on(acquire(&store, 0, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(e1, 1);
        assert_eq!(loaded0.high_water_epoch(), 0);
        assert_eq!(counter0.high_water_epoch, 0);
        store.advance_ms(LEASE_TTL_MS + 100);

        // Fresh acquire with request_id "req-win1" commits epoch 2 (suppose reply was lost on host reload).
        let loaded1 = block_on(load(&store, "doc-a")).unwrap();
        let counter1 = block_on(load_epoch_counter(&store)).unwrap();
        let AcquirePlan::Commit {
            outcome,
            checks,
            writes,
            window,
        } = plan_acquire_with_request(
            &loaded1,
            &counter1,
            None,
            Some("req-win1"),
            store.now_ms(),
            || "tok_req1".into(),
        )
        .unwrap()
        else {
            unreachable!();
        };
        block_on(store.transact_bounded(
            state::Transaction {
                schema_version: 0,
                checks,
                writes,
                occurrences: Vec::new(),
                wakes: Vec::new(),
            },
            window,
        ))
        .unwrap();
        let AcquireOutcome::Acquired {
            token: t2,
            epoch: e2,
            previous_high_water_epoch: p2,
            ..
        } = outcome
        else {
            unreachable!();
        };
        assert_eq!(e2, 2);
        assert_eq!(p2, 1);

        // A DIFFERENT window (different or no request_id) is DENIED while tok_req1 is active!
        let loaded2 = block_on(load(&store, "doc-a")).unwrap();
        let counter2 = block_on(load_epoch_counter(&store)).unwrap();
        let denied = plan_acquire_with_request(
            &loaded2,
            &counter2,
            None,
            Some("req-win2"),
            store.now_ms(),
            || "tok_other".into(),
        )
        .unwrap();
        assert!(matches!(denied, AcquirePlan::Denied(_)));

        // Reloaded win1 retries with the SAME request_id "req-win1" while active -> recovers exact (tok_req1, epoch 2, prev 1)!
        let AcquirePlan::Commit {
            outcome: rec_active,
            checks,
            writes,
            window,
        } = plan_acquire_with_request(
            &loaded2,
            &counter2,
            None,
            Some("req-win1"),
            store.now_ms(),
            || "unused".into(),
        )
        .unwrap()
        else {
            unreachable!();
        };
        block_on(store.transact_bounded(
            state::Transaction {
                schema_version: 0,
                checks,
                writes,
                occurrences: Vec::new(),
                wakes: Vec::new(),
            },
            window,
        ))
        .unwrap();
        let AcquireOutcome::Acquired {
            token: rt,
            epoch: re,
            previous_high_water_epoch: rp,
            ..
        } = rec_active
        else {
            unreachable!();
        };
        assert_eq!(rt, t2);
        assert_eq!(re, e2);
        assert_eq!(rp, 1);

        // If tok_req1 expires before win1 retries (with no intervening window), retrying with "req-win1"
        // mints epoch 3 and still reports previous_high_water_epoch == 1!
        store.advance_ms(LEASE_TTL_MS + 100);
        let loaded3 = block_on(load(&store, "doc-a")).unwrap();
        let counter3 = block_on(load_epoch_counter(&store)).unwrap();
        let AcquirePlan::Commit {
            outcome: rec_expired,
            checks,
            writes,
            window,
        } = plan_acquire_with_request(
            &loaded3,
            &counter3,
            None,
            Some("req-win1"),
            store.now_ms(),
            || "tok_req1_b".into(),
        )
        .unwrap()
        else {
            unreachable!();
        };
        block_on(store.transact_bounded(
            state::Transaction {
                schema_version: 0,
                checks,
                writes,
                occurrences: Vec::new(),
                wakes: Vec::new(),
            },
            window,
        ))
        .unwrap();
        let AcquireOutcome::Acquired {
            epoch: e3,
            previous_high_water_epoch: p3,
            ..
        } = rec_expired
        else {
            unreachable!();
        };
        assert_eq!(e3, 3);
        assert_eq!(p3, 1);
    }
}
