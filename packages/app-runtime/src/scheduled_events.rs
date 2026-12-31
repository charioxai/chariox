//! Scheduled and filtered App events (`capabilities.schedules` and `capabilities.eventRouting`).
//!
//! Apps never directly prompt or spawn Chariox agents: they register bounded, durable
//! schedules and deterministic event filter rules that emit domain events into the
//! kernel's wake/inbox pipeline strictly while the installation holds authoritative active
//! subscription standing.
//!
//! Standalone Event Generators (`chariox-aegs-*` / `chariox-aeds`) remain completely
//! independent and work with zero Apps installed.
//!
//! Stage 2 developer entitlement attestation (`chariox.developer-entitlement.v1` in
//! `signatures/reviews/`) is reserved via the validated `attestation_ref` metadata slot
//! on schedules and filter rules without enforcing Stage 2 distribution policy in Stage 1.

mod cron;
mod filter;
mod store;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use cron::{CronSchedule, ScheduleSpec};
pub use filter::{
    validate_filter, EventFilterExpr, DEFAULT_MAX_FILTER_CLAUSES, DEFAULT_MAX_FILTER_DEPTH,
};
pub use store::{
    create_tables_sql, EventFilterRuleRecord, EventScheduleRecord, LifecycleStanding,
    OutboxTerminalFailure, SubscriptionStanding,
};

/// Production default minimum schedule interval (60 seconds).
pub const DEFAULT_MIN_INTERVAL_MS: u64 = 60_000;
/// Maximum durable schedules permitted per App installation.
pub const DEFAULT_MAX_SCHEDULES_PER_INSTALLATION: usize = 32;
/// Maximum durable filter rules permitted per App installation.
pub const DEFAULT_MAX_FILTER_RULES_PER_INSTALLATION: usize = 64;
/// Maximum `schedule_id` byte length so derived `sched:<schedule_id>:<slot_ms>` occurrence/wake
/// identifiers never exceed the 128-byte kernel wake ID limit (`6 + 96 + 1 + 20 = 123 <= 128`).
pub const MAX_SCHEDULE_ID_LEN: usize = 96;
/// Maximum `rule_id` byte length so derived route identifiers stay within 128 bytes.
pub const MAX_RULE_ID_LEN: usize = 120;
/// Stage 2 reserved entitlement schema identifier documented for future enforcement.
pub const STAGE2_ATTESTATION_SCHEMA: &str = "chariox.developer-entitlement.v1";

/// Configurable bounds enforced on schedule & filter registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleLimits {
    pub min_interval_ms: u64,
    pub max_schedules_per_installation: usize,
    pub max_filter_rules_per_installation: usize,
    pub max_filter_depth: usize,
    pub max_filter_clauses: usize,
}

impl Default for ScheduleLimits {
    fn default() -> Self {
        Self {
            min_interval_ms: DEFAULT_MIN_INTERVAL_MS,
            max_schedules_per_installation: DEFAULT_MAX_SCHEDULES_PER_INSTALLATION,
            max_filter_rules_per_installation: DEFAULT_MAX_FILTER_RULES_PER_INSTALLATION,
            max_filter_depth: DEFAULT_MAX_FILTER_DEPTH,
            max_filter_clauses: DEFAULT_MAX_FILTER_CLAUSES,
        }
    }
}

/// Typed errors returned by the scheduled & filtered events registry.
#[derive(Debug, thiserror::Error)]
pub enum ScheduledEventError {
    #[error("INVALID_SCHEDULE: {0}")]
    InvalidSchedule(String),
    #[error("INTERVAL_TOO_SHORT: interval {actual_ms} ms is below minimum {min_ms} ms")]
    IntervalTooShort { actual_ms: u64, min_ms: u64 },
    #[error("SCHEDULE_LIMIT_EXCEEDED: installation reached maximum of {max} schedules")]
    ScheduleLimitExceeded { max: usize },
    #[error("FILTER_RULE_LIMIT_EXCEEDED: installation reached maximum of {max} filter rules")]
    FilterRuleLimitExceeded { max: usize },
    #[error("INVALID_FILTER: {0}")]
    InvalidFilter(String),
    #[error("FILTER_TOO_DEEP: filter depth exceeds maximum of {max}")]
    FilterTooDeep { max: usize },
    #[error("FILTER_TOO_COMPLEX: filter clause count exceeds maximum of {max}")]
    FilterTooComplex { max: usize },
    #[error("INVALID_ATTESTATION_REF: {0}")]
    InvalidAttestationRef(String),
    #[error("SCHEDULE_NOT_FOUND: schedule does not exist")]
    ScheduleNotFound,
    #[error("FILTER_RULE_NOT_FOUND: filter rule does not exist")]
    FilterRuleNotFound,
    #[error("DATABASE_ERROR: {0}")]
    Database(#[from] rusqlite::Error),
}

impl ScheduledEventError {
    /// Stable machine-readable refusal code for protocol/broker callers.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidSchedule(_) => "INVALID_SCHEDULE",
            Self::IntervalTooShort { .. } => "INTERVAL_TOO_SHORT",
            Self::ScheduleLimitExceeded { .. } => "SCHEDULE_LIMIT_EXCEEDED",
            Self::FilterRuleLimitExceeded { .. } => "FILTER_RULE_LIMIT_EXCEEDED",
            Self::InvalidFilter(_) => "INVALID_FILTER",
            Self::FilterTooDeep { .. } => "FILTER_TOO_DEEP",
            Self::FilterTooComplex { .. } => "FILTER_TOO_COMPLEX",
            Self::InvalidAttestationRef(_) => "INVALID_ATTESTATION_REF",
            Self::ScheduleNotFound => "SCHEDULE_NOT_FOUND",
            Self::FilterRuleNotFound => "FILTER_RULE_NOT_FOUND",
            Self::Database(_) => "DATABASE_ERROR",
        }
    }
}

pub type Result<T> = std::result::Result<T, ScheduledEventError>;

/// Parameters to create or update a durable cadence-based App schedule.
/// Subscription standing is always derived authoritatively from `app_event_subscriptions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpsertScheduleRequest {
    pub owner_id: String,
    pub installation_id: String,
    pub schedule_id: String,
    pub event_name: String,
    pub spec: ScheduleSpec,
    pub enabled: bool,
    /// Reserved Stage 2 developer entitlement attestation slot (`chariox.developer-entitlement.v1`).
    pub attestation_ref: Option<String>,
}

/// Parameters to create or update a durable App event filter rule.
/// Subscription standing is always derived authoritatively from `app_event_subscriptions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpsertFilterRuleRequest {
    pub owner_id: String,
    pub installation_id: String,
    pub rule_id: String,
    pub source_event: String,
    pub target_event: String,
    pub filter: EventFilterExpr,
    pub enabled: bool,
    /// Reserved Stage 2 developer entitlement attestation slot (`chariox.developer-entitlement.v1`).
    pub attestation_ref: Option<String>,
}

/// Durable coalesced due schedule occurrence persisted in `app_event_schedule_outbox`
/// until acknowledged via [`ScheduledEventStore::ack_occurrence`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DueOccurrence {
    /// Deterministic idempotent occurrence ID: `sched:<schedule_id>:<slot_ms>`.
    pub occurrence_id: String,
    pub owner_id: String,
    pub installation_id: String,
    pub schedule_id: String,
    pub event_name: String,
    pub slot_ms: i64,
    pub missed_fires_in_gap: u64,
    pub total_missed_fires: u64,
    pub missed_fires_truncated: bool,
    pub next_fire_at_ms: i64,
    pub payload: Value,
    pub attestation_ref: Option<String>,
}

/// Matched filter rule output produced when an incoming external generator event passes a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilteredEventMatch {
    pub owner_id: String,
    pub installation_id: String,
    pub rule_id: String,
    pub route_id: Option<String>,
    pub source_event: String,
    pub target_event: String,
    pub attestation_ref: Option<String>,
}

/// Evaluation outcome when checking whether a specific inbox route has an explicitly
/// associated event filter rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteFilterDecision {
    /// No filter rule is explicitly associated with `(owner_id, installation_id, route_id)`.
    /// Ordinary routes (including ones named `filter:...`) proceed normally.
    NotFiltered,
    /// An explicitly associated filter rule matched with active subscription standing.
    Matched(FilteredEventMatch),
    /// An explicitly associated filter rule exists, but did not match, is disabled,
    /// or its installation lacks active subscription standing.
    Suppressed,
}

/// Builds canonical boundary sample schedule payloads matching the JSON contract emitted by
/// [`ScheduledEventStore::poll_due_occurrences`], covering multiple distinct `slotMs`,
/// `firedAtMs`, `occurrenceId`, `missedFires` (`0` and `> 0`), `totalMissedFires` (including
/// large lifetime counts), and `missedFiresTruncated` (`false` and `true`) values for
/// registration-time schema validation.
pub fn sample_schedule_payloads(schedule_id: &str, event_name: &str, now_ms: i64) -> Vec<Value> {
    let slot_a = now_ms;
    let slot_b = now_ms.saturating_add(60_000);
    let slot_c = now_ms.saturating_add(3_600_000);
    vec![
        store::build_schedule_payload(
            schedule_id,
            &format!("sched:{schedule_id}:{slot_a}"),
            event_name,
            slot_a,
            slot_a,
            0,
            0,
            false,
        ),
        store::build_schedule_payload(
            schedule_id,
            &format!("sched:{schedule_id}:{slot_b}"),
            event_name,
            slot_b,
            slot_b.saturating_add(500),
            2,
            5,
            false,
        ),
        store::build_schedule_payload(
            schedule_id,
            &format!("sched:{schedule_id}:{slot_c}"),
            event_name,
            slot_c,
            slot_c.saturating_add(3_600_000),
            100,
            10_000,
            true,
        ),
    ]
}

const ALL_EMITTED_SCHEDULE_FIELDS: &[&str] = &[
    "scheduleId",
    "occurrenceId",
    "eventName",
    "slotMs",
    "firedAtMs",
    "missedFires",
    "totalMissedFires",
    "missedFiresTruncated",
];

/// Structurally validates a declared incoming event JSON Schema AST against the full emitted
/// schedule payload contract so no schema accepted at registration can discard future valid
/// schedule occurrences (e.g. via `maximum`, `exclusiveMaximum`, `minimum > 0`,
/// `exclusiveMinimum >= 0`, `multipleOf`, `minLength`, `maxLength`, `pattern`, `const`, `enum`,
/// `not`, conditional branches, or combinators narrowing dynamic fields).
pub fn validate_schedule_event_schema(schema: &Value) -> std::result::Result<(), String> {
    validate_schedule_object_schema(schema, 0)
}

fn validate_schedule_object_schema(
    schema: &Value,
    depth: usize,
) -> std::result::Result<(), String> {
    const MAX_INSPECT_DEPTH: usize = 16;
    const DYNAMIC_INT_FIELDS: &[&str] = &["slotMs", "firedAtMs", "missedFires", "totalMissedFires"];
    if depth > MAX_INSPECT_DEPTH {
        return Err("schedule payload schema nesting depth exceeds limit".to_string());
    }
    if schema == &Value::Bool(false) {
        return Err("schedule payload schema cannot be boolean false".to_string());
    }
    let Some(obj) = schema.as_object() else {
        return Ok(());
    };
    if obj.contains_key("not") {
        return Err("schedule payload schema must not use top-level 'not'".to_string());
    }
    for conditional in [
        "if",
        "then",
        "else",
        "dependencies",
        "dependentSchemas",
        "dependentRequired",
        "patternProperties",
        "propertyNames",
    ] {
        if obj.contains_key(conditional) {
            return Err(format!(
                "schedule payload schema must not constrain emitted ticks with '{conditional}'"
            ));
        }
    }
    if let Some(max_props) = obj.get("maxProperties").and_then(Value::as_u64) {
        if (max_props as usize) < ALL_EMITTED_SCHEDULE_FIELDS.len() {
            return Err(format!(
                "schedule payload schema maxProperties ({max_props}) is below emitted field count"
            ));
        }
    }
    if let Some(min_props) = obj.get("minProperties").and_then(Value::as_u64) {
        if (min_props as usize) > ALL_EMITTED_SCHEDULE_FIELDS.len() {
            return Err(format!(
                "schedule payload schema minProperties ({min_props}) exceeds emitted field count"
            ));
        }
    }
    let props = obj.get("properties").and_then(Value::as_object);
    if obj.get("additionalProperties") == Some(&Value::Bool(false)) {
        let Some(props_map) = props else {
            return Err(
                "schedule payload schema with additionalProperties:false must declare all emitted properties"
                    .to_string(),
            );
        };
        for field in ALL_EMITTED_SCHEDULE_FIELDS {
            if !props_map.contains_key(*field) {
                return Err(format!(
                    "schedule payload schema with additionalProperties:false omits emitted field '{field}'"
                ));
            }
        }
    }
    if let Some(props_map) = props {
        for field in DYNAMIC_INT_FIELDS {
            if let Some(prop_schema) = props_map.get(*field) {
                validate_dynamic_int_field_schema(field, prop_schema, 0)?;
            }
        }
        if let Some(prop_schema) = props_map.get("occurrenceId") {
            validate_dynamic_string_field_schema("occurrenceId", prop_schema, 0)?;
        }
        if let Some(prop_schema) = props_map.get("missedFiresTruncated") {
            validate_dynamic_bool_field_schema("missedFiresTruncated", prop_schema, 0)?;
        }
    }
    for combiner in ["allOf", "anyOf", "oneOf"] {
        if let Some(items) = obj.get(combiner).and_then(Value::as_array) {
            for sub in items {
                validate_schedule_object_schema(sub, depth + 1)?;
            }
        }
    }
    Ok(())
}

fn validate_dynamic_int_field_schema(
    field: &str,
    schema: &Value,
    depth: usize,
) -> std::result::Result<(), String> {
    if depth > 8 {
        return Err(format!("schema for '{field}' exceeds nesting limit"));
    }
    if schema == &Value::Bool(false) {
        return Err(format!("schema for '{field}' cannot be false"));
    }
    let Some(obj) = schema.as_object() else {
        return Ok(());
    };
    for forbidden in ["const", "enum", "maximum", "exclusiveMaximum", "not"] {
        if obj.contains_key(forbidden) {
            return Err(format!(
                "dynamic schedule field '{field}' must not use constraining keyword '{forbidden}'"
            ));
        }
    }
    if let Some(min) = obj.get("minimum").and_then(Value::as_f64) {
        if min > 0.0 {
            return Err(format!(
                "dynamic schedule field '{field}' must not set minimum > 0 ({min})"
            ));
        }
    }
    if let Some(ex_min) = obj.get("exclusiveMinimum").and_then(Value::as_f64) {
        if ex_min >= 0.0 {
            return Err(format!(
                "dynamic schedule field '{field}' must not set exclusiveMinimum >= 0 ({ex_min})"
            ));
        }
    }
    if let Some(mult) = obj.get("multipleOf").and_then(Value::as_f64) {
        if (mult - 1.0).abs() > f64::EPSILON {
            return Err(format!(
                "dynamic schedule field '{field}' must not set multipleOf ({mult})"
            ));
        }
    }
    for combiner in ["allOf", "anyOf", "oneOf"] {
        if let Some(items) = obj.get(combiner).and_then(Value::as_array) {
            for sub in items {
                validate_dynamic_int_field_schema(field, sub, depth + 1)?;
            }
        }
    }
    for branch in ["if", "then", "else"] {
        if let Some(sub) = obj.get(branch) {
            validate_dynamic_int_field_schema(field, sub, depth + 1)?;
        }
    }
    Ok(())
}

fn validate_dynamic_string_field_schema(
    field: &str,
    schema: &Value,
    depth: usize,
) -> std::result::Result<(), String> {
    if depth > 8 {
        return Err(format!("schema for '{field}' exceeds nesting limit"));
    }
    if schema == &Value::Bool(false) {
        return Err(format!("schema for '{field}' cannot be false"));
    }
    let Some(obj) = schema.as_object() else {
        return Ok(());
    };
    for forbidden in [
        "const",
        "enum",
        "minLength",
        "maxLength",
        "pattern",
        "format",
        "not",
    ] {
        if obj.contains_key(forbidden) {
            return Err(format!(
                "dynamic schedule field '{field}' must not use constraining keyword '{forbidden}'"
            ));
        }
    }
    for combiner in ["allOf", "anyOf", "oneOf"] {
        if let Some(items) = obj.get(combiner).and_then(Value::as_array) {
            for sub in items {
                validate_dynamic_string_field_schema(field, sub, depth + 1)?;
            }
        }
    }
    for branch in ["if", "then", "else"] {
        if let Some(sub) = obj.get(branch) {
            validate_dynamic_string_field_schema(field, sub, depth + 1)?;
        }
    }
    Ok(())
}

fn validate_dynamic_bool_field_schema(
    field: &str,
    schema: &Value,
    depth: usize,
) -> std::result::Result<(), String> {
    if depth > 8 {
        return Err(format!("schema for '{field}' exceeds nesting limit"));
    }
    if schema == &Value::Bool(false) {
        return Err(format!("schema for '{field}' cannot be false"));
    }
    let Some(obj) = schema.as_object() else {
        return Ok(());
    };
    for forbidden in ["const", "not"] {
        if obj.contains_key(forbidden) {
            return Err(format!(
                "dynamic schedule field '{field}' must not use constraining keyword '{forbidden}'"
            ));
        }
    }
    if let Some(values) = obj.get("enum").and_then(Value::as_array) {
        let has_true = values.iter().any(|v| v == &Value::Bool(true));
        let has_false = values.iter().any(|v| v == &Value::Bool(false));
        if !(has_true && has_false) {
            return Err(format!(
                "dynamic schedule field '{field}' enum must allow both true and false"
            ));
        }
    }
    for combiner in ["allOf", "anyOf", "oneOf"] {
        if let Some(items) = obj.get(combiner).and_then(Value::as_array) {
            for sub in items {
                validate_dynamic_bool_field_schema(field, sub, depth + 1)?;
            }
        }
    }
    for branch in ["if", "then", "else"] {
        if let Some(sub) = obj.get(branch) {
            validate_dynamic_bool_field_schema(field, sub, depth + 1)?;
        }
    }
    Ok(())
}

/// Durable SQLite-backed schedule & deterministic filter registry for App events.
#[derive(Clone)]
pub struct ScheduledEventStore {
    conn: Arc<Mutex<Connection>>,
    limits: ScheduleLimits,
}

impl ScheduledEventStore {
    /// Opens or creates the durable SQLite database at `db_path` with production defaults.
    pub fn open(db_path: &Path) -> Result<Self> {
        Self::open_with_limits(db_path, ScheduleLimits::default())
    }

    /// Opens or creates the durable SQLite database with custom limits (e.g. shorter interval in tests).
    pub fn open_with_limits(db_path: &Path, limits: ScheduleLimits) -> Result<Self> {
        let conn = Connection::open(db_path)?;
        store::configure_connection(&conn)?;
        store::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            limits,
        })
    }

    /// Opens an in-memory SQLite store (for isolated unit tests).
    pub fn open_in_memory(limits: ScheduleLimits) -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        store::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            limits,
        })
    }

    pub fn limits(&self) -> ScheduleLimits {
        self.limits
    }

    /// Sets whether `(owner_id, installation_id)` holds an active subscription/entitlement.
    /// Does not overwrite `lifecycle_standing`.
    ///
    /// When effective eligibility (`active && lifecycle_standing.is_allowed()`) transitions
    /// from false to true, any stale `next_fire_at_ms <= now_ms` on enabled schedules is
    /// cleanly advanced strictly after `now_ms` so re-enabling NEVER causes a catch-up burst.
    pub fn set_subscription_active(
        &self,
        owner_id: &str,
        installation_id: &str,
        active: bool,
        now_ms: i64,
    ) -> Result<SubscriptionStanding> {
        validate_identifier(owner_id, "owner_id")?;
        validate_identifier(installation_id, "installation_id")?;
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::set_subscription_active(&mut conn, owner_id, installation_id, active, now_ms)
    }

    /// Updates kernel installation lifecycle eligibility independently of subscription standing.
    /// Existing rows preserve their `active` subscription standing (so starting/restarting a
    /// worker NEVER re-enables a revoked subscription), while a newly created row initializes
    /// `active = default_subscription_active`.
    pub fn set_lifecycle_standing(
        &self,
        owner_id: &str,
        installation_id: &str,
        lifecycle_standing: LifecycleStanding,
        default_subscription_active: bool,
        now_ms: i64,
    ) -> Result<SubscriptionStanding> {
        validate_identifier(owner_id, "owner_id")?;
        validate_identifier(installation_id, "installation_id")?;
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::set_lifecycle_standing(
            &mut conn,
            owner_id,
            installation_id,
            lifecycle_standing,
            default_subscription_active,
            now_ms,
        )
    }

    /// Reads the durable subscription standing flag (`active`) for `(owner_id, installation_id)`.
    pub fn is_subscription_active(&self, owner_id: &str, installation_id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::is_subscription_active(&conn, owner_id, installation_id)
    }

    /// Reads effective delivery eligibility (`active && lifecycle_standing == Allowed`).
    pub fn is_delivery_eligible(&self, owner_id: &str, installation_id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::is_delivery_eligible(&conn, owner_id, installation_id)
    }

    /// Reads the full durable subscription standing row, if one has been recorded yet.
    pub fn subscription_standing(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<Option<SubscriptionStanding>> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::get_subscription_standing(&conn, owner_id, installation_id)
    }

    /// Lists all `(owner_id, installation_id)` pairs that currently have schedules,
    /// outbox rows, filter rules, or subscription standing recorded in this store.
    pub fn list_tracked_installations(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::list_tracked_installations(&conn)
    }

    /// Atomically re-owns every schedule, outbox item, filter rule, and subscription
    /// standing of `old_owner` to `new_owner` (used during Cloud enrollment).
    pub fn enroll_owner(&self, old_owner: &str, new_owner: &str) -> Result<usize> {
        validate_identifier(old_owner, "old_owner")?;
        validate_identifier(new_owner, "new_owner")?;
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::enroll_owner(&mut conn, old_owner, new_owner)
    }

    /// Validates a schedule registration request (including `schedule_id` <= 96 bytes,
    /// cadence bounds, and per-installation cap) WITHOUT mutating SQLite.
    pub fn validate_schedule_request(
        &self,
        req: &UpsertScheduleRequest,
        now_ms: i64,
    ) -> Result<()> {
        self.validate_schedule_request_with_cap(req, now_ms, None)
    }

    /// Validates a schedule registration request using an optional tighter manifest cap.
    pub fn validate_schedule_request_with_cap(
        &self,
        req: &UpsertScheduleRequest,
        now_ms: i64,
        max_schedules_cap: Option<usize>,
    ) -> Result<()> {
        let _ = self.validate_and_compute_schedule(req, now_ms)?;
        let limit = match max_schedules_cap {
            Some(cap) => self.limits.max_schedules_per_installation.min(cap),
            None => self.limits.max_schedules_per_installation,
        };
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::check_schedule_limit(
            &conn,
            &req.owner_id,
            &req.installation_id,
            &req.schedule_id,
            limit,
        )
    }

    /// Registers or updates a durable schedule after validating cadence, caps,
    /// and optional Stage 2 `attestation_ref`.
    pub fn upsert_schedule(
        &self,
        req: UpsertScheduleRequest,
        now_ms: i64,
    ) -> Result<EventScheduleRecord> {
        self.upsert_schedule_with_cap(req, now_ms, None)
    }

    /// Registers or updates a durable schedule enforcing an optional tighter manifest cap.
    pub fn upsert_schedule_with_cap(
        &self,
        req: UpsertScheduleRequest,
        now_ms: i64,
        max_schedules_cap: Option<usize>,
    ) -> Result<EventScheduleRecord> {
        let (cron_expr, interval_ms, next_fire_at_ms) =
            self.validate_and_compute_schedule(&req, now_ms)?;
        let limit = match max_schedules_cap {
            Some(cap) => self.limits.max_schedules_per_installation.min(cap),
            None => self.limits.max_schedules_per_installation,
        };

        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::upsert_schedule(
            &mut conn,
            store::UpsertScheduleRow {
                owner_id: &req.owner_id,
                installation_id: &req.installation_id,
                schedule_id: &req.schedule_id,
                event_name: &req.event_name,
                cron_expr: cron_expr.as_deref(),
                interval_ms,
                enabled: req.enabled,
                attestation_ref: req.attestation_ref.as_deref(),
                next_fire_at_ms,
                now_ms,
                max_per_installation: limit,
            },
        )
    }

    fn validate_and_compute_schedule(
        &self,
        req: &UpsertScheduleRequest,
        now_ms: i64,
    ) -> Result<(Option<String>, Option<i64>, i64)> {
        validate_identifier(&req.owner_id, "owner_id")?;
        validate_identifier(&req.installation_id, "installation_id")?;
        validate_identifier_max(&req.schedule_id, "schedule_id", MAX_SCHEDULE_ID_LEN)?;
        validate_event_name(&req.event_name, "event_name")?;
        validate_attestation_ref(req.attestation_ref.as_deref())?;

        match &req.spec {
            ScheduleSpec::Interval { interval_ms } => {
                if *interval_ms < self.limits.min_interval_ms {
                    return Err(ScheduledEventError::IntervalTooShort {
                        actual_ms: *interval_ms,
                        min_ms: self.limits.min_interval_ms,
                    });
                }
                let step = i64::try_from(*interval_ms).map_err(|_| {
                    ScheduledEventError::InvalidSchedule("interval_ms exceeds i64".to_string())
                })?;
                let next = now_ms.checked_add(step).ok_or_else(|| {
                    ScheduledEventError::InvalidSchedule("next_fire_at_ms overflow".to_string())
                })?;
                Ok((None, Some(step), next))
            }
            ScheduleSpec::Cron { expr } => {
                let parsed = CronSchedule::parse(expr)?;
                let next = parsed.next_after_ms(now_ms)?;
                Ok((Some(expr.trim().to_string()), None, next))
            }
        }
    }

    /// Enables or disables a single schedule. Re-enabling advances any stale `next_fire_at_ms`
    /// strictly past `now_ms` to prevent catch-up bursts.
    pub fn set_schedule_enabled(
        &self,
        owner_id: &str,
        installation_id: &str,
        schedule_id: &str,
        enabled: bool,
        now_ms: i64,
    ) -> Result<EventScheduleRecord> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::set_schedule_enabled(
            &mut conn,
            owner_id,
            installation_id,
            schedule_id,
            enabled,
            now_ms,
        )
    }

    /// Lists all schedules for `(owner_id, installation_id)`.
    pub fn list_schedules(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<Vec<EventScheduleRecord>> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::list_schedules(&conn, owner_id, installation_id)
    }

    /// Removes a single durable schedule and any of its outbox rows, freeing its slot against
    /// `maxSchedules`. Returns [`ScheduledEventError::ScheduleNotFound`] if the schedule does not exist.
    pub fn remove_schedule(
        &self,
        owner_id: &str,
        installation_id: &str,
        schedule_id: &str,
    ) -> Result<()> {
        validate_identifier(owner_id, "owner_id")?;
        validate_identifier(installation_id, "installation_id")?;
        validate_identifier_max(schedule_id, "schedule_id", MAX_SCHEDULE_ID_LEN)?;
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::remove_schedule(&mut conn, owner_id, installation_id, schedule_id)
    }

    /// Reports whether `(owner_id, installation_id)` has any schedules or unacked schedule outbox rows.
    pub fn has_schedule_state(&self, owner_id: &str, installation_id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::has_schedule_state(&conn, owner_id, installation_id)
    }

    /// Reports whether `(owner_id, installation_id)` has an enabled schedule already due at
    /// `now_ms` or an unacknowledged schedule occurrence waiting in the outbox.
    pub fn has_due_or_pending_work(
        &self,
        owner_id: &str,
        installation_id: &str,
        now_ms: i64,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::has_due_or_pending_work(&conn, owner_id, installation_id, now_ms)
    }

    /// Reconciles `(owner_id, installation_id)`'s enabled schedules and unacked outbox rows
    /// against its active signed release's `capabilities.schedules` grant (`allowed_events` and
    /// `max_schedules`). Disables any schedule whose grant/event was removed or exceeds the
    /// lowered cap (keeping the earliest `max_schedules` enabled schedules by
    /// `(created_at_ms ASC, schedule_id ASC)`).
    pub fn reconcile_installation_schedule_grant(
        &self,
        owner_id: &str,
        installation_id: &str,
        allowed_events: Option<&HashSet<String>>,
        max_schedules: usize,
        now_ms: i64,
    ) -> Result<usize> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::reconcile_installation_schedule_grant(
            &mut conn,
            owner_id,
            installation_id,
            allowed_events,
            max_schedules,
            now_ms,
        )
    }

    /// Deletes all schedules, outbox entries, filter rules, and subscription state for an installation.
    pub fn remove_installation(&self, owner_id: &str, installation_id: &str) -> Result<()> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::remove_installation(&mut conn, owner_id, installation_id)
    }

    /// Polls all due schedules at `now_ms` in one atomic SQLite transaction:
    /// - Enforces authoritative `app_event_subscriptions.active = 1` and `lifecycle_standing = 'allowed'`.
    /// - Coalesces any missed downtime ticks into at most ONE real matching slot per schedule,
    ///   persisting the occurrence into `app_event_schedule_outbox` in the SAME transaction
    ///   that advances `next_fire_at_ms` and `last_fired_at_ms`.
    /// - Returns ALL unacknowledged outbox occurrences until [`Self::ack_occurrence`] is called.
    pub fn poll_due_occurrences(&self, now_ms: i64) -> Result<Vec<DueOccurrence>> {
        self.poll_due_occurrences_excluding(now_ms, &HashSet::new())
    }

    /// Same as [`Self::poll_due_occurrences`], skipping any `(owner_id, installation_id)` pairs
    /// in `excluded` (e.g. installations whose durable state could not be read transiently) so
    /// healthy installations continue firing without interruption.
    pub fn poll_due_occurrences_excluding(
        &self,
        now_ms: i64,
        excluded: &HashSet<(String, String)>,
    ) -> Result<Vec<DueOccurrence>> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::poll_due_occurrences(&mut conn, now_ms, excluded)
    }

    /// Lists all unacknowledged due occurrences currently persisted in the outbox for active subscriptions.
    pub fn list_pending_occurrences(&self) -> Result<Vec<DueOccurrence>> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::list_pending_occurrences(&conn)
    }

    /// Durably acknowledges a dispatched schedule occurrence so subsequent polls do not redeliver it.
    pub fn ack_occurrence(
        &self,
        owner_id: &str,
        installation_id: &str,
        occurrence_id: &str,
        acked_at_ms: i64,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::ack_occurrence(
            &mut conn,
            owner_id,
            installation_id,
            occurrence_id,
            acked_at_ms,
        )
    }

    /// Terminally settles an unacknowledged outbox occurrence that cannot be delivered due to
    /// a permanent contract incompatibility (e.g. post-update schema break), recording `reason`
    /// so it does not spin or grow the outbox indefinitely.
    pub fn settle_occurrence_failed(
        &self,
        owner_id: &str,
        installation_id: &str,
        occurrence_id: &str,
        reason: &str,
        settled_at_ms: i64,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::settle_occurrence_failed(
            &mut conn,
            owner_id,
            installation_id,
            occurrence_id,
            reason,
            settled_at_ms,
        )
    }

    /// Lists terminally failed outbox occurrences recorded for `(owner_id, installation_id)`.
    pub fn list_terminal_failed_occurrences(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<Vec<OutboxTerminalFailure>> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::list_terminal_failed_occurrences(&conn, owner_id, installation_id)
    }

    /// Validates a filter rule registration request (IDs, filter depth/clauses,
    /// and per-installation cap) WITHOUT mutating SQLite.
    pub fn validate_filter_rule_request(&self, req: &UpsertFilterRuleRequest) -> Result<()> {
        let _ = self.validate_filter_rule_fields(req)?;
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::check_filter_rule_limit(
            &conn,
            &req.owner_id,
            &req.installation_id,
            &req.rule_id,
            self.limits.max_filter_rules_per_installation,
        )
    }

    /// Registers or updates a deterministic event filter rule (`capabilities.eventRouting`).
    pub fn upsert_filter_rule(
        &self,
        req: UpsertFilterRuleRequest,
        now_ms: i64,
    ) -> Result<EventFilterRuleRecord> {
        self.upsert_filter_rule_with_route(req, None, now_ms)
    }

    /// Registers or updates a deterministic event filter rule explicitly associated with
    /// an inbox `route_id` (stored directly in SQLite; never inferred from route ID prefixes).
    pub fn upsert_filter_rule_with_route(
        &self,
        req: UpsertFilterRuleRequest,
        route_id: Option<&str>,
        now_ms: i64,
    ) -> Result<EventFilterRuleRecord> {
        self.upsert_filter_rule_with_route_instance(req, route_id, None, false, now_ms)
    }

    /// Registers or updates a deterministic event filter rule explicitly bound to a specific
    /// inbox `route_id` and durable `route_instance_id`, tracking whether initial route
    /// activation (unpause) is still pending.
    pub fn upsert_filter_rule_with_route_instance(
        &self,
        req: UpsertFilterRuleRequest,
        route_id: Option<&str>,
        route_instance_id: Option<&str>,
        pending_activation: bool,
        now_ms: i64,
    ) -> Result<EventFilterRuleRecord> {
        if let Some(rid) = route_id {
            validate_identifier(rid, "route_id")?;
        }
        let filter_json = self.validate_filter_rule_fields(&req)?;

        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::upsert_filter_rule(
            &mut conn,
            store::UpsertFilterRuleRow {
                owner_id: &req.owner_id,
                installation_id: &req.installation_id,
                rule_id: &req.rule_id,
                route_id,
                route_instance_id,
                pending_activation,
                source_event: &req.source_event,
                target_event: &req.target_event,
                filter_json: &filter_json,
                enabled: req.enabled,
                attestation_ref: req.attestation_ref.as_deref(),
                now_ms,
                max_per_installation: self.limits.max_filter_rules_per_installation,
            },
        )
    }

    /// Clears `pending_activation` once the newly created filter route has been activated.
    pub fn mark_filter_rule_activated(
        &self,
        owner_id: &str,
        installation_id: &str,
        rule_id: &str,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::mark_filter_rule_activated(&mut conn, owner_id, installation_id, rule_id)
    }

    /// Looks up the filter rule explicitly bound to `(owner_id, installation_id, route_id)`.
    pub fn find_filter_rule_by_route(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
    ) -> Result<Option<EventFilterRuleRecord>> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::find_filter_rule_by_route(&conn, owner_id, installation_id, route_id)
    }

    fn validate_filter_rule_fields(&self, req: &UpsertFilterRuleRequest) -> Result<String> {
        validate_identifier(&req.owner_id, "owner_id")?;
        validate_identifier(&req.installation_id, "installation_id")?;
        validate_identifier_max(&req.rule_id, "rule_id", MAX_RULE_ID_LEN)?;
        validate_event_name(&req.source_event, "source_event")?;
        validate_event_name(&req.target_event, "target_event")?;
        validate_attestation_ref(req.attestation_ref.as_deref())?;
        validate_filter(
            &req.filter,
            self.limits.max_filter_depth,
            self.limits.max_filter_clauses,
        )?;
        serde_json::to_string(&req.filter).map_err(|err| {
            ScheduledEventError::InvalidFilter(format!("cannot serialize filter: {err}"))
        })
    }

    /// Lists all filter rules for `(owner_id, installation_id)`.
    pub fn list_filter_rules(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<Vec<EventFilterRuleRecord>> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::list_filter_rules(&conn, owner_id, installation_id)
    }

    /// Deletes any filter rule explicitly associated with `(owner_id, installation_id, route_id)`.
    /// Called when an inbox route is removed so reusing the route ID never inherits an old filter.
    pub fn delete_filter_rule_by_route(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::delete_filter_rule_by_route(&mut conn, owner_id, installation_id, route_id)
    }

    /// Deletes any stale filter rule whose stored `route_instance_id` does not match
    /// `current_instance_id`, returning `true` if a stale rule was removed.
    pub fn delete_stale_filter_rule_for_route(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
        current_instance_id: &str,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::delete_filter_rule_if_instance_mismatch(
            &mut conn,
            owner_id,
            installation_id,
            route_id,
            current_instance_id,
        )
    }

    /// Returns whether `(owner_id, installation_id, route_id)` has an active filter rule matching
    /// `current_route_instance_id` (when provided). Automatically deletes any stale rule left
    /// behind by a previously removed route instance so reused route IDs never inherit old filters.
    pub fn has_filter_rule_for_route_instance(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
        current_route_instance_id: Option<&str>,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        let Some(rule) =
            store::find_filter_rule_by_route(&conn, owner_id, installation_id, route_id)?
        else {
            return Ok(false);
        };
        if let (Some(bound_inst), Some(live_inst)) =
            (rule.route_instance_id.as_deref(), current_route_instance_id)
        {
            if bound_inst != live_inst {
                let _ = store::delete_filter_rule_if_instance_mismatch(
                    &mut conn,
                    owner_id,
                    installation_id,
                    route_id,
                    live_inst,
                )?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Evaluates whether a delivery arriving on `(owner_id, installation_id, route_id)` is
    /// governed by an explicitly associated filter rule. Routes without an explicit association
    /// (including ordinary routes legitimately named `filter:...`) return `NotFiltered`.
    pub fn evaluate_rule_for_route(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
        source_event: &str,
        payload: &Value,
    ) -> Result<RouteFilterDecision> {
        self.evaluate_rule_for_route_instance(
            owner_id,
            installation_id,
            route_id,
            None,
            source_event,
            payload,
        )
    }

    /// Same as [`Self::evaluate_rule_for_route`], verifying `route_instance_id` when supplied and
    /// cleaning up any stale filter rule left behind by an earlier removed route instance.
    pub fn evaluate_rule_for_route_instance(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
        current_route_instance_id: Option<&str>,
        source_event: &str,
        payload: &Value,
    ) -> Result<RouteFilterDecision> {
        let (rule_opt, eligible) = {
            let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
            let rule =
                store::find_filter_rule_by_route(&conn, owner_id, installation_id, route_id)?;
            let Some(rule) = rule else {
                return Ok(RouteFilterDecision::NotFiltered);
            };
            if let (Some(bound_inst), Some(live_inst)) =
                (rule.route_instance_id.as_deref(), current_route_instance_id)
            {
                if bound_inst != live_inst {
                    let _ = store::delete_filter_rule_if_instance_mismatch(
                        &mut conn,
                        owner_id,
                        installation_id,
                        route_id,
                        live_inst,
                    )?;
                    return Ok(RouteFilterDecision::NotFiltered);
                }
            }
            let eligible = store::is_delivery_eligible(&conn, owner_id, installation_id)?;
            (Some(rule), eligible)
        };
        let Some(rule) = rule_opt else {
            return Ok(RouteFilterDecision::NotFiltered);
        };
        if !rule.enabled || !eligible || rule.source_event != source_event {
            return Ok(RouteFilterDecision::Suppressed);
        }
        let expr: EventFilterExpr = serde_json::from_str(&rule.filter_json).map_err(|err| {
            ScheduledEventError::InvalidFilter(format!("corrupt stored filter: {err}"))
        })?;
        validate_filter(
            &expr,
            self.limits.max_filter_depth,
            self.limits.max_filter_clauses,
        )?;
        if expr.matches(payload) {
            Ok(RouteFilterDecision::Matched(FilteredEventMatch {
                owner_id: rule.owner_id,
                installation_id: rule.installation_id,
                rule_id: rule.rule_id,
                route_id: rule.route_id,
                source_event: rule.source_event,
                target_event: rule.target_event,
                attestation_ref: rule.attestation_ref,
            }))
        } else {
            Ok(RouteFilterDecision::Suppressed)
        }
    }

    /// Evaluates an incoming event payload from a standalone Event Generator against all
    /// enabled filter rules whose installation holds an active subscription.
    pub fn evaluate_incoming_event(
        &self,
        owner_id: &str,
        source_event: &str,
        payload: &Value,
    ) -> Result<Vec<FilteredEventMatch>> {
        let rules = {
            let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
            store::list_eligible_filter_rules_for_event(&conn, owner_id, source_event)?
        };
        let mut matches = Vec::new();
        for rule in rules {
            let expr: EventFilterExpr = serde_json::from_str(&rule.filter_json).map_err(|err| {
                ScheduledEventError::InvalidFilter(format!("corrupt stored filter: {err}"))
            })?;
            validate_filter(
                &expr,
                self.limits.max_filter_depth,
                self.limits.max_filter_clauses,
            )?;
            if expr.matches(payload) {
                matches.push(FilteredEventMatch {
                    owner_id: rule.owner_id,
                    installation_id: rule.installation_id,
                    rule_id: rule.rule_id,
                    route_id: rule.route_id,
                    source_event: rule.source_event,
                    target_event: rule.target_event,
                    attestation_ref: rule.attestation_ref,
                });
            }
        }
        Ok(matches)
    }
}

fn validate_identifier(value: &str, field: &str) -> Result<()> {
    validate_identifier_max(value, field, 128)
}

fn validate_identifier_max(value: &str, field: &str, max_len: usize) -> Result<()> {
    if value.is_empty()
        || value.len() > max_len
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
    {
        return Err(ScheduledEventError::InvalidSchedule(format!(
            "{field} must be 1..={max_len} safe identifier characters"
        )));
    }
    Ok(())
}

fn validate_event_name(value: &str, field: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'/'))
    {
        return Err(ScheduledEventError::InvalidSchedule(format!(
            "{field} must be 1..=128 safe event name characters"
        )));
    }
    Ok(())
}

/// Validates the reserved Stage 2 developer entitlement attestation metadata reference
/// without enforcing Stage 2 TUF/Developer Center verification in Stage 1.
pub fn validate_attestation_ref(value: Option<&str>) -> Result<()> {
    let Some(raw) = value else {
        return Ok(());
    };
    if raw.is_empty()
        || raw.len() > 256
        || raw.bytes().any(|b| !(0x21..=0x7e).contains(&b))
        || raw.contains("..")
    {
        return Err(ScheduledEventError::InvalidAttestationRef(
            "attestation_ref must be 1..=256 printable non-whitespace ASCII characters without '..'"
                .to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod grant_reconciliation_tests {
    use super::*;

    fn req(schedule_id: &str, event_name: &str) -> UpsertScheduleRequest {
        UpsertScheduleRequest {
            owner_id: "alice".into(),
            installation_id: "inst-1".into(),
            schedule_id: schedule_id.into(),
            event_name: event_name.into(),
            spec: ScheduleSpec::Interval {
                interval_ms: 60_000,
            },
            enabled: true,
            attestation_ref: None,
        }
    }

    #[test]
    fn remove_schedule_frees_slot_and_clears_outbox() {
        let store = ScheduledEventStore::open_in_memory(ScheduleLimits::default()).unwrap();
        store
            .set_subscription_active("alice", "inst-1", true, 1_000)
            .unwrap();
        store
            .upsert_schedule_with_cap(req("sched-a", "tick"), 1_000, Some(1))
            .unwrap();
        assert!(matches!(
            store.upsert_schedule_with_cap(req("sched-b", "tick"), 1_000, Some(1)),
            Err(ScheduledEventError::ScheduleLimitExceeded { max: 1 })
        ));
        // Poll once to create an unacked outbox row, then remove the schedule.
        let due = store.poll_due_occurrences(62_000).unwrap();
        assert_eq!(due.len(), 1);
        store.remove_schedule("alice", "inst-1", "sched-a").unwrap();
        assert!(store.list_schedules("alice", "inst-1").unwrap().is_empty());
        assert!(store.list_pending_occurrences().unwrap().is_empty());
        assert!(matches!(
            store.remove_schedule("alice", "inst-1", "sched-a"),
            Err(ScheduledEventError::ScheduleNotFound)
        ));
        // Slot is now free for `sched-b`.
        store
            .upsert_schedule_with_cap(req("sched-b", "tick"), 62_000, Some(1))
            .unwrap();
        assert_eq!(store.list_schedules("alice", "inst-1").unwrap().len(), 1);
    }

    #[test]
    fn reconcile_installation_schedule_grant_enforces_event_set_cap_and_revocation() {
        let store = ScheduledEventStore::open_in_memory(ScheduleLimits::default()).unwrap();
        store
            .set_subscription_active("alice", "inst-1", true, 1_000)
            .unwrap();
        store
            .upsert_schedule(req("sched-1", "tick_a"), 1_000)
            .unwrap();
        store
            .upsert_schedule(req("sched-2", "tick_b"), 2_000)
            .unwrap();
        store
            .upsert_schedule(req("sched-3", "tick_a"), 3_000)
            .unwrap();

        // Drop `tick_b` from allowed events while keeping `tick_a` and cap=2.
        let allow_a: HashSet<String> = ["tick_a".to_string()].into_iter().collect();
        let disabled = store
            .reconcile_installation_schedule_grant("alice", "inst-1", Some(&allow_a), 2, 4_000)
            .unwrap();
        assert_eq!(disabled, 1);
        let list = store.list_schedules("alice", "inst-1").unwrap();
        assert!(
            list.iter()
                .find(|s| s.schedule_id == "sched-1")
                .unwrap()
                .enabled
        );
        assert!(
            !list
                .iter()
                .find(|s| s.schedule_id == "sched-2")
                .unwrap()
                .enabled
        );
        assert!(
            list.iter()
                .find(|s| s.schedule_id == "sched-3")
                .unwrap()
                .enabled
        );

        // Lower maxSchedules to 1 -> keeps earliest enabled (`sched-1`), disables `sched-3`.
        let disabled = store
            .reconcile_installation_schedule_grant("alice", "inst-1", Some(&allow_a), 1, 5_000)
            .unwrap();
        assert_eq!(disabled, 1);
        let list = store.list_schedules("alice", "inst-1").unwrap();
        assert!(
            list.iter()
                .find(|s| s.schedule_id == "sched-1")
                .unwrap()
                .enabled
        );
        assert!(
            !list
                .iter()
                .find(|s| s.schedule_id == "sched-3")
                .unwrap()
                .enabled
        );

        // Revoke `capabilities.schedules` entirely (`None`) -> disables remaining schedule.
        let disabled = store
            .reconcile_installation_schedule_grant("alice", "inst-1", None, 0, 6_000)
            .unwrap();
        assert_eq!(disabled, 1);
        let list = store.list_schedules("alice", "inst-1").unwrap();
        assert!(list.iter().all(|s| !s.enabled));
    }

    #[test]
    fn enroll_owner_migrates_all_four_tables_atomically_and_is_idempotent() {
        let store = ScheduledEventStore::open_in_memory(ScheduleLimits::default()).unwrap();
        store
            .set_subscription_active("local", "inst-1", true, 1_000)
            .unwrap();
        store
            .upsert_schedule(
                UpsertScheduleRequest {
                    owner_id: "local".into(),
                    installation_id: "inst-1".into(),
                    schedule_id: "s1".into(),
                    event_name: "tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                1_000,
            )
            .unwrap();
        // Produce a pending outbox row.
        let due = store.poll_due_occurrences(61_000).unwrap();
        assert_eq!(due.len(), 1);
        store
            .upsert_filter_rule_with_route(
                UpsertFilterRuleRequest {
                    owner_id: "local".into(),
                    installation_id: "inst-1".into(),
                    rule_id: "r1".into(),
                    source_event: "github.push".into(),
                    target_event: "filtered_push".into(),
                    filter: EventFilterExpr::Eq {
                        field: "branch".into(),
                        value: serde_json::json!("main"),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                Some("filter:r1"),
                2_000,
            )
            .unwrap();

        let migrated = store.enroll_owner("local", "cloud-owner").unwrap();
        assert!(migrated >= 4, "all four tables must migrate rows");
        // Second call is idempotent.
        assert_eq!(store.enroll_owner("local", "cloud-owner").unwrap(), 0);

        assert!(store.list_schedules("local", "inst-1").unwrap().is_empty());
        assert!(store
            .list_filter_rules("local", "inst-1")
            .unwrap()
            .is_empty());
        assert!(store
            .subscription_standing("local", "inst-1")
            .unwrap()
            .is_none());

        assert_eq!(
            store.list_schedules("cloud-owner", "inst-1").unwrap().len(),
            1
        );
        assert_eq!(
            store
                .list_filter_rules("cloud-owner", "inst-1")
                .unwrap()
                .len(),
            1
        );
        assert!(store
            .subscription_standing("cloud-owner", "inst-1")
            .unwrap()
            .is_some_and(|s| s.is_eligible()));
        let pending = store.list_pending_occurrences().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].owner_id, "cloud-owner");
        assert_eq!(
            store.list_tracked_installations().unwrap(),
            vec![("cloud-owner".to_string(), "inst-1".to_string())]
        );
    }

    #[test]
    fn has_due_or_pending_work_tracks_due_schedules_and_unacked_outbox() {
        let store = ScheduledEventStore::open_in_memory(ScheduleLimits::default()).unwrap();
        store
            .set_subscription_active("alice", "inst-1", true, 1_000)
            .unwrap();
        assert!(!store
            .has_due_or_pending_work("alice", "inst-1", 1_000)
            .unwrap());
        store
            .upsert_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "inst-1".into(),
                    schedule_id: "s1".into(),
                    event_name: "tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                1_000,
            )
            .unwrap();
        // Future schedule is not due yet.
        assert!(!store
            .has_due_or_pending_work("alice", "inst-1", 60_999)
            .unwrap());
        // At due time, schedule counts as waiting work.
        assert!(store
            .has_due_or_pending_work("alice", "inst-1", 61_000)
            .unwrap());
        // Poll moves occurrence into unacked outbox and advances next_fire_at_ms -> still pending!
        let due = store.poll_due_occurrences(61_000).unwrap();
        assert_eq!(due.len(), 1);
        assert!(store
            .has_due_or_pending_work("alice", "inst-1", 61_001)
            .unwrap());
        // Acking the outbox row clears waiting work until the next due slot.
        assert!(store
            .ack_occurrence("alice", "inst-1", &due[0].occurrence_id, 61_002)
            .unwrap());
        assert!(!store
            .has_due_or_pending_work("alice", "inst-1", 61_002)
            .unwrap());
    }
}
