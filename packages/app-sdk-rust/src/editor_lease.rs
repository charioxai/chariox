//! Shared single-writer editor fencing token for Chariox Apps (Documents, Excalidraw, etc.).
//!
//! Each resource (`resource_id`, e.g. a document ID or `"scene"`) keeps a durable monotonic
//! `high_water_epoch` alongside at most one active time-bounded `(token, epoch)` pair in a single
//! CAS-versioned App state key (`STATE_KEY`).
//!
//! - Acquiring and releasing belong exclusively to human windows (`is_human_window`).
//! - Fresh acquires mint an opaque 128-bit random token and increment `high_water_epoch`, which
//!   never resets on release or expiry.
//! - Renewals extend TTL only on an exact active `(token, epoch == high_water_epoch)` match and
//!   never silently reacquire after expiry or takeover.
//! - Denied acquires return no token, epoch, or holder.
//! - Human writes validate `(token, epoch)` BEFORE content-version CAS in the same atomic
//!   transaction (`verify_write_tx`), refreshing TTL atomically on commit.

use crate::{
    app_types::{ActorKind, AppError, InvocationContext},
    error, state,
};
use serde_json::{json, Value};
use std::{
    collections::{hash_map::RandomState, BTreeMap},
    future::Future,
    hash::{BuildHasher, Hasher},
    time::{SystemTime, UNIX_EPOCH},
};

pub const STATE_KEY: &str = "editor_leases";
pub const LEASE_TTL_MS: u64 = 15_000;
pub const READONLY_MESSAGE: &str = "View only, open for editing in another window";
const OWNER_ONLY_MESSAGE: &str = "Only the person's open window may do this";
const DEFAULT_ATTEMPTS: usize = 8;
const SCHEMA_VERSION: u32 = 0;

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
}

/// Per-resource fencing slot. `high_water_epoch` is strictly monotonic and persists across
/// release and expiry so a suspended ex-editor can never overwrite after a successor closes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResourceSlot {
    pub high_water_epoch: u64,
    pub active: Option<ActiveLease>,
}

/// All resource fencing slots serialized into `STATE_KEY`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeaseTable {
    slots: BTreeMap<String, ResourceSlot>,
}

impl LeaseTable {
    pub fn parse(text: &str) -> Result<Self, AppError> {
        let value: Value = serde_json::from_str(text)
            .map_err(|_| error("INVALID_STATE", "the editor state is damaged"))?;
        let obj = value["resources"]
            .as_object()
            .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
        let mut slots = BTreeMap::new();
        for (resource_id, raw_slot) in obj {
            check_id("resource_id", resource_id)?;
            let high_water_epoch = raw_slot["high_water_epoch"]
                .as_u64()
                .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
            let active = match &raw_slot["active"] {
                Value::Null => None,
                Value::Object(map) => {
                    let token = map
                        .get("token")
                        .and_then(Value::as_str)
                        .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                    check_id("lease_token", token)?;
                    let epoch = map
                        .get("epoch")
                        .and_then(Value::as_u64)
                        .filter(|&e| e >= 1 && e <= high_water_epoch)
                        .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                    let expires_at_ms = map
                        .get("expires_at_ms")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| error("INVALID_STATE", "the editor state is damaged"))?;
                    Some(ActiveLease {
                        token: token.to_owned(),
                        epoch,
                        expires_at_ms,
                    })
                }
                _ => return Err(error("INVALID_STATE", "the editor state is damaged")),
            };
            slots.insert(
                resource_id.clone(),
                ResourceSlot {
                    high_water_epoch,
                    active,
                },
            );
        }
        Ok(Self { slots })
    }

    pub fn to_json_string(&self) -> String {
        let mut resources = serde_json::Map::with_capacity(self.slots.len());
        for (resource_id, slot) in &self.slots {
            let active = match &slot.active {
                Some(a) => json!({
                    "token": a.token,
                    "epoch": a.epoch,
                    "expires_at_ms": a.expires_at_ms,
                }),
                None => Value::Null,
            };
            resources.insert(
                resource_id.clone(),
                json!({
                    "high_water_epoch": slot.high_water_epoch,
                    "active": active,
                }),
            );
        }
        Value::Object(serde_json::Map::from_iter([(
            "resources".to_owned(),
            Value::Object(resources),
        )]))
        .to_string()
    }

    pub fn active(&self, resource_id: &str, now_ms: u64) -> Option<&ActiveLease> {
        self.slots
            .get(resource_id)
            .and_then(|slot| slot.active.as_ref())
            .filter(|active| active.expires_at_ms > now_ms)
    }

    pub fn high_water_epoch(&self, resource_id: &str) -> u64 {
        self.slots
            .get(resource_id)
            .map_or(0, |slot| slot.high_water_epoch)
    }

    /// Clears expired active entries while preserving every resource's durable `high_water_epoch`.
    pub fn prune_expired(&mut self, now_ms: u64) {
        for slot in self.slots.values_mut() {
            if slot
                .active
                .as_ref()
                .is_some_and(|active| active.expires_at_ms <= now_ms)
            {
                slot.active = None;
            }
        }
    }

    /// Removes a resource's slot permanently (call only when a resource ID is permanently deleted
    /// and can never be reused).
    pub fn remove_slot(&mut self, resource_id: &str) -> bool {
        self.slots.remove(resource_id).is_some()
    }
}

/// Snapshot of `STATE_KEY` together with its CAS version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadedLeases {
    pub table: LeaseTable,
    pub version: Option<u64>,
}

impl LoadedLeases {
    pub fn check(&self) -> state::Check {
        state::Check {
            key: STATE_KEY.into(),
            version: self.version,
        }
    }

    pub fn has_active_lease(&self, resource_id: &str, now_ms: u64) -> bool {
        self.table.active(resource_id, now_ms).is_some()
    }
}

/// Result of `acquire_editor`. Denied responses intentionally omit token, epoch, and holder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcquireOutcome {
    Acquired {
        token: String,
        epoch: u64,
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
                expires_at_ms,
                ttl_ms,
            } => json!({
                "acquired": true,
                "lease_token": token,
                "lease_epoch": epoch,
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
        check: state::Check,
        write: state::Write,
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
            "lease_token and lease_epoch must be provided together",
        )),
        (Some(tok_val), Some(epoch_val)) => {
            let token = tok_val
                .as_str()
                .ok_or_else(|| error("INVALID_ARGUMENT", "lease_token must be a string"))?;
            check_id("lease_token", token)?;
            let epoch = epoch_val.as_u64().filter(|&e| e >= 1).ok_or_else(|| {
                error("INVALID_ARGUMENT", "lease_epoch must be a positive integer")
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

/// Parses required `(lease_token, lease_epoch)` for `release_editor`.
pub fn parse_required_token(input: &Value) -> Result<LeaseToken, AppError> {
    parse_optional_token_pair(input)?.ok_or_else(|| {
        error(
            "INVALID_ARGUMENT",
            "lease_token and lease_epoch are required",
        )
    })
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

/// Plans a fresh acquire (`renew == None`) or renewal (`renew == Some(pair)`) without mutating
/// state yet, so callers can combine the returned `(Check, Write)` with App-specific checks.
pub fn plan_acquire(
    loaded: &LoadedLeases,
    resource_id: &str,
    renew: Option<&LeaseToken>,
    now_ms: u64,
    mint_token: impl FnOnce() -> String,
) -> Result<AcquirePlan, AppError> {
    check_id("resource_id", resource_id)?;
    let existing_slot = loaded.table.slots.get(resource_id);
    let active = existing_slot
        .and_then(|s| s.active.as_ref())
        .filter(|a| a.expires_at_ms > now_ms);
    let current_high_water = existing_slot.map_or(0, |s| s.high_water_epoch);

    let (token, epoch) = match renew {
        Some(provided) => {
            check_id("lease_token", &provided.token)?;
            match active {
                Some(a)
                    if a.token == provided.token
                        && a.epoch == provided.epoch
                        && a.epoch == current_high_water =>
                {
                    (a.token.clone(), a.epoch)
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
                return Ok(AcquirePlan::Denied(AcquireOutcome::Denied {
                    expires_at_ms: Some(a.expires_at_ms),
                    ttl_ms: LEASE_TTL_MS,
                }));
            }
            let next_epoch = current_high_water
                .checked_add(1)
                .ok_or_else(|| error("INVALID_STATE", "editor epoch overflow"))?;
            let token = mint_token();
            check_id("lease_token", &token)?;
            (token, next_epoch)
        }
    };

    let expires_at_ms = now_ms.saturating_add(LEASE_TTL_MS);
    let mut next_table = loaded.table.clone();
    next_table.prune_expired(now_ms);
    next_table.slots.insert(
        resource_id.to_owned(),
        ResourceSlot {
            high_water_epoch: epoch,
            active: Some(ActiveLease {
                token: token.clone(),
                epoch,
                expires_at_ms,
            }),
        },
    );
    Ok(AcquirePlan::Commit {
        outcome: AcquireOutcome::Acquired {
            token,
            epoch,
            expires_at_ms,
            ttl_ms: LEASE_TTL_MS,
        },
        check: loaded.check(),
        write: state::Write::Put((STATE_KEY.into(), next_table.to_json_string())),
    })
}

/// Plans an explicit release for `(token, epoch)`: clears only `active` on exact active match
/// while preserving `high_water_epoch`. Returns `Ok(None)` when the caller does not hold the
/// active lease.
pub fn plan_release(
    loaded: &LoadedLeases,
    resource_id: &str,
    provided: &LeaseToken,
    now_ms: u64,
) -> Result<Option<(state::Check, state::Write)>, AppError> {
    check_id("resource_id", resource_id)?;
    check_id("lease_token", &provided.token)?;
    let Some(slot) = loaded.table.slots.get(resource_id) else {
        return Ok(None);
    };
    let Some(active) = slot.active.as_ref().filter(|a| a.expires_at_ms > now_ms) else {
        return Ok(None);
    };
    if active.token != provided.token || active.epoch != provided.epoch {
        return Ok(None);
    }

    let mut next_table = loaded.table.clone();
    next_table.prune_expired(now_ms);
    if let Some(next_slot) = next_table.slots.get_mut(resource_id) {
        next_slot.active = None;
    }
    Ok(Some((
        loaded.check(),
        state::Write::Put((STATE_KEY.into(), next_table.to_json_string())),
    )))
}

/// Validates a human window's fencing token BEFORE content-version CAS and returns the
/// `(state::Check, state::Write)` pair to include in the App's own atomic transaction (refreshing
/// TTL atomically on commit). Never creates or reacquires a lease.
pub fn verify_write_tx(
    loaded: &LoadedLeases,
    resource_id: &str,
    provided: &LeaseToken,
    now_ms: u64,
) -> Result<(state::Check, state::Write), AppError> {
    check_id("resource_id", resource_id)?;
    check_id("lease_token", &provided.token)?;
    let Some(slot) = loaded.table.slots.get(resource_id) else {
        return Err(error("LEASE_LOST", READONLY_MESSAGE));
    };
    let Some(active) = slot.active.as_ref().filter(|a| a.expires_at_ms > now_ms) else {
        return Err(error("LEASE_LOST", READONLY_MESSAGE));
    };
    if provided.epoch != slot.high_water_epoch
        || active.epoch != provided.epoch
        || active.token != provided.token
    {
        return Err(error("LEASE_LOST", READONLY_MESSAGE));
    }

    let expires_at_ms = now_ms.saturating_add(LEASE_TTL_MS);
    let mut next_table = loaded.table.clone();
    next_table.prune_expired(now_ms);
    next_table.slots.insert(
        resource_id.to_owned(),
        ResourceSlot {
            high_water_epoch: slot.high_water_epoch,
            active: Some(ActiveLease {
                token: active.token.clone(),
                epoch: active.epoch,
                expires_at_ms,
            }),
        },
    );
    Ok((
        loaded.check(),
        state::Write::Put((STATE_KEY.into(), next_table.to_json_string())),
    ))
}

/// Validates delete permissions with agent/human parity and removes the deleted resource's slot:
/// - Human callers require the active unexpired `(token, epoch == high_water_epoch)` (so a second,
///   read-only window without the active token is refused with `LEASE_LOST`).
/// - Agent callers are refused with the same `LEASE_LOST` while any window holds an active lease,
///   and succeed when no window is actively editing.
pub fn verify_delete_tx(
    loaded: &LoadedLeases,
    resource_id: &str,
    provided: Option<&LeaseToken>,
    is_human: bool,
    now_ms: u64,
) -> Result<(state::Check, Option<state::Write>), AppError> {
    check_id("resource_id", resource_id)?;
    if is_human {
        let token = provided.ok_or_else(|| error("LEASE_LOST", READONLY_MESSAGE))?;
        let _ = verify_write_tx(loaded, resource_id, token, now_ms)?;
    } else if loaded.has_active_lease(resource_id, now_ms) {
        return Err(error("LEASE_LOST", READONLY_MESSAGE));
    }

    let mut next_table = loaded.table.clone();
    next_table.prune_expired(now_ms);
    let removed = next_table.remove_slot(resource_id);
    let write = if removed || next_table != loaded.table {
        Some(state::Write::Put((
            STATE_KEY.into(),
            next_table.to_json_string(),
        )))
    } else {
        None
    };
    Ok((loaded.check(), write))
}

/// Injectable backing store, clock, and token generator for both WASI runtime and unit tests.
pub trait LeaseStore {
    fn get(&self, key: &str) -> impl Future<Output = Result<Option<state::StateRecord>, AppError>>;
    fn transact(
        &self,
        tx: state::Transaction,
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

    async fn transact(&self, tx: state::Transaction) -> Result<state::Committed, AppError> {
        state::transact(tx).await
    }

    fn now_ms(&self) -> u64 {
        default_now_ms()
    }

    fn mint_token(&self) -> String {
        default_mint_token()
    }
}

pub async fn load<S: LeaseStore>(store: &S) -> Result<LoadedLeases, AppError> {
    match store.get(STATE_KEY).await? {
        Some(record) => Ok(LoadedLeases {
            table: LeaseTable::parse(&record.value)?,
            version: Some(record.version),
        }),
        None => Ok(LoadedLeases::default()),
    }
}

/// Acquires or renews a resource lease with CAS retries (ideal for single-resource Apps like
/// Excalidraw where the resource always exists).
pub async fn acquire<S: LeaseStore>(
    store: &S,
    resource_id: &str,
    renew: Option<&LeaseToken>,
) -> Result<AcquireOutcome, AppError> {
    for _ in 0..DEFAULT_ATTEMPTS {
        let loaded = load(store).await?;
        let now_ms = store.now_ms();
        match plan_acquire(&loaded, resource_id, renew, now_ms, || store.mint_token())? {
            AcquirePlan::Denied(outcome) => return Ok(outcome),
            AcquirePlan::Commit {
                outcome,
                check,
                write,
            } => {
                match store
                    .transact(state::Transaction {
                        schema_version: SCHEMA_VERSION,
                        checks: vec![check],
                        writes: vec![write],
                        occurrences: vec![],
                        wakes: vec![],
                    })
                    .await
                {
                    Ok(_) => return Ok(outcome),
                    Err(err) if err.code == "CONFLICT" => continue,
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

/// Releases a resource lease on exact active `(token, epoch)` match while preserving
/// `high_water_epoch`.
pub async fn release<S: LeaseStore>(
    store: &S,
    resource_id: &str,
    provided: &LeaseToken,
) -> Result<bool, AppError> {
    for _ in 0..DEFAULT_ATTEMPTS {
        let loaded = load(store).await?;
        let now_ms = store.now_ms();
        let Some((check, write)) = plan_release(&loaded, resource_id, provided, now_ms)? else {
            return Ok(false);
        };
        match store
            .transact(state::Transaction {
                schema_version: SCHEMA_VERSION,
                checks: vec![check],
                writes: vec![write],
                occurrences: vec![],
                wakes: vec![],
            })
            .await
        {
            Ok(_) => return Ok(true),
            Err(err) if err.code == "CONFLICT" => continue,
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
    use std::cell::{Cell, RefCell};

    struct FakeStore {
        records: RefCell<BTreeMap<String, state::StateRecord>>,
        now: Cell<u64>,
        seq: Cell<u64>,
    }

    impl FakeStore {
        fn new(now_ms: u64) -> Self {
            Self {
                records: RefCell::new(BTreeMap::new()),
                now: Cell::new(now_ms),
                seq: Cell::new(0),
            }
        }
        fn set_now(&self, now_ms: u64) {
            self.now.set(now_ms);
        }
    }

    impl LeaseStore for FakeStore {
        async fn get(&self, key: &str) -> Result<Option<state::StateRecord>, AppError> {
            Ok(self.records.borrow().get(key).cloned())
        }

        async fn transact(&self, tx: state::Transaction) -> Result<state::Committed, AppError> {
            let mut map = self.records.borrow_mut();
            for check in &tx.checks {
                let actual = map.get(&check.key).map(|r| r.version);
                if actual != check.version {
                    return Err(error("CONFLICT", "version mismatch"));
                }
            }
            for write in tx.writes {
                match write {
                    state::Write::Put((key, value)) => {
                        let next = map.get(&key).map_or(1, |r| r.version + 1);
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
            Ok(state::Committed {
                revision: 1,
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
        let store = FakeStore::new(1_000);
        let first = block_on(acquire(&store, "scene", None)).unwrap();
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

        // Second caller is denied with zero token/epoch/holder fields.
        let denied = block_on(acquire(&store, "scene", None)).unwrap();
        let denied_json = denied.to_json_with("version", json!("7"));
        assert_eq!(denied_json["acquired"], json!(false));
        assert_eq!(denied_json["expires_at_ms"], json!(16_000));
        assert_eq!(denied_json["version"], json!("7"));
        assert!(denied_json.get("lease_token").is_none());
        assert!(denied_json.get("lease_epoch").is_none());
        assert!(denied_json.get("editor").is_none());

        // Release preserves high_water_epoch; next acquire gets epoch 2.
        assert!(block_on(release(
            &store,
            "scene",
            &LeaseToken {
                token: t1.clone(),
                epoch: e1,
            },
        ))
        .unwrap());
        let loaded = block_on(load(&store)).unwrap();
        assert_eq!(loaded.table.high_water_epoch("scene"), 1);
        assert!(!loaded.has_active_lease("scene", 1_000));

        let second = block_on(acquire(&store, "scene", None)).unwrap();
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

        // After expiry, renewal does NOT silently reacquire; fresh acquire increments to epoch 3.
        store.set_now(20_000);
        let expired_renew = block_on(acquire(
            &store,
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

        let third = block_on(acquire(&store, "scene", None)).unwrap();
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
        } = block_on(acquire(&store, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };

        // Window A sleeps past TTL; Window B acquires (epoch 2) and closes cleanly.
        store.set_now(20_000);
        let AcquireOutcome::Acquired {
            token: t2,
            epoch: e2,
            ..
        } = block_on(acquire(&store, "doc-a", None)).unwrap()
        else {
            unreachable!();
        };
        assert_eq!(e2, 2);
        assert!(block_on(release(
            &store,
            "doc-a",
            &LeaseToken {
                token: t2,
                epoch: e2,
            },
        ))
        .unwrap());

        // Window A wakes up and attempts a write with its old (t1, e1) -> LEASE_LOST.
        let loaded = block_on(load(&store)).unwrap();
        let err = verify_write_tx(
            &loaded,
            "doc-a",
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
    fn parse_token_rejects_partial_pairs_and_agent_lease_args() {
        assert_eq!(
            parse_acquire_renewal(&json!({ "lease_token": "abc" }))
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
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
        } = block_on(acquire(&store, "doc-1", None)).unwrap()
        else {
            unreachable!();
        };
        let loaded = block_on(load(&store)).unwrap();

        // Agent delete while Window A is editing -> LEASE_LOST.
        let agent_err = verify_delete_tx(&loaded, "doc-1", None, false, 2_000).unwrap_err();
        assert_eq!(agent_err.code, "LEASE_LOST");
        assert_eq!(agent_err.message, READONLY_MESSAGE);

        // Second read-only human window delete (no token) -> exact same LEASE_LOST.
        let human_ro_err = verify_delete_tx(&loaded, "doc-1", None, true, 2_000).unwrap_err();
        assert_eq!(human_ro_err.code, "LEASE_LOST");
        assert_eq!(human_ro_err.message, READONLY_MESSAGE);

        // Active human editor window delete -> allowed, removes slot.
        let (_check, write) = verify_delete_tx(
            &loaded,
            "doc-1",
            Some(&LeaseToken {
                token: t1.clone(),
                epoch: e1,
            }),
            true,
            2_000,
        )
        .unwrap();
        assert!(write.is_some());

        // After Window A releases, agent delete succeeds too.
        assert!(block_on(release(
            &store,
            "doc-1",
            &LeaseToken {
                token: t1,
                epoch: e1,
            },
        ))
        .unwrap());
        let loaded_after = block_on(load(&store)).unwrap();
        assert!(verify_delete_tx(&loaded_after, "doc-1", None, false, 2_500).is_ok());
    }
}
