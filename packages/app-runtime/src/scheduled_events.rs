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
/// `firedAtMs`, `occurrenceId`, `missedFires` (`0` and `> 0`), `totalMissedFires`, and
/// `missedFiresTruncated` (`false` and `true`) values for registration-time schema validation.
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
            100,
            true,
        ),
    ]
}

/// Returns `true` if a declared incoming event JSON schema pins dynamic schedule fields
/// (`slotMs`, `firedAtMs`, `occurrenceId`, `missedFires`, `totalMissedFires`, or
/// `missedFiresTruncated`) to constants or finite enumerations that would break real future ticks.
pub fn schema_pins_dynamic_schedule_fields(schema: &Value) -> bool {
    schema_pins_dynamic_fields_inner(schema, 0)
}

fn schema_pins_dynamic_fields_inner(schema: &Value, depth: usize) -> bool {
    const MAX_INSPECT_DEPTH: usize = 16;
    const UNBOUNDED_DYNAMIC_FIELDS: &[&str] = &[
        "slotMs",
        "firedAtMs",
        "occurrenceId",
        "missedFires",
        "totalMissedFires",
    ];
    if depth > MAX_INSPECT_DEPTH {
        return false;
    }
    let Some(obj) = schema.as_object() else {
        return false;
    };
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        for field in UNBOUNDED_DYNAMIC_FIELDS {
            if let Some(prop_schema) = props.get(*field) {
                if field_schema_is_pinned(prop_schema, false, 0) {
                    return true;
                }
            }
        }
        if let Some(prop_schema) = props.get("missedFiresTruncated") {
            if field_schema_is_pinned(prop_schema, true, 0) {
                return true;
            }
        }
    }
    for combiner in ["allOf", "anyOf", "oneOf"] {
        if let Some(items) = obj.get(combiner).and_then(Value::as_array) {
            if items
                .iter()
                .any(|sub| schema_pins_dynamic_fields_inner(sub, depth + 1))
            {
                return true;
            }
        }
    }
    for branch in ["if", "then", "else"] {
        if let Some(sub) = obj.get(branch) {
            if schema_pins_dynamic_fields_inner(sub, depth + 1) {
                return true;
            }
        }
    }
    false
}

fn field_schema_is_pinned(schema: &Value, allow_full_bool_enum: bool, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    let Some(obj) = schema.as_object() else {
        return false;
    };
    if obj.contains_key("const") {
        return true;
    }
    if let Some(values) = obj.get("enum").and_then(Value::as_array) {
        if allow_full_bool_enum {
            let has_true = values.iter().any(|v| v == &Value::Bool(true));
            let has_false = values.iter().any(|v| v == &Value::Bool(false));
            if !(has_true && has_false) {
                return true;
            }
        } else {
            return true;
        }
    }
    for combiner in ["allOf", "anyOf", "oneOf"] {
        if let Some(items) = obj.get(combiner).and_then(Value::as_array) {
            if items
                .iter()
                .any(|sub| field_schema_is_pinned(sub, allow_full_bool_enum, depth + 1))
            {
                return true;
            }
        }
    }
    false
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

    /// Validates a schedule registration request (including `schedule_id` <= 96 bytes,
    /// cadence bounds, and per-installation cap) WITHOUT mutating SQLite.
    pub fn validate_schedule_request(
        &self,
        req: &UpsertScheduleRequest,
        now_ms: i64,
    ) -> Result<()> {
        let _ = self.validate_and_compute_schedule(req, now_ms)?;
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::check_schedule_limit(
            &conn,
            &req.owner_id,
            &req.installation_id,
            &req.schedule_id,
            self.limits.max_schedules_per_installation,
        )
    }

    /// Registers or updates a durable schedule after validating cadence, caps,
    /// and optional Stage 2 `attestation_ref`.
    pub fn upsert_schedule(
        &self,
        req: UpsertScheduleRequest,
        now_ms: i64,
    ) -> Result<EventScheduleRecord> {
        let (cron_expr, interval_ms, next_fire_at_ms) =
            self.validate_and_compute_schedule(&req, now_ms)?;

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
                max_per_installation: self.limits.max_schedules_per_installation,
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

    /// Deletes all schedules, outbox entries, filter rules, and subscription state for an installation.
    pub fn remove_installation(&self, owner_id: &str, installation_id: &str) -> Result<()> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::remove_installation(&mut conn, owner_id, installation_id)
    }

    /// Polls all due schedules at `now_ms` in one atomic SQLite transaction:
    /// - Enforces authoritative `app_event_subscriptions.active = 1` for every schedule.
    /// - Coalesces any missed downtime ticks into at most ONE real matching slot per schedule,
    ///   persisting the occurrence into `app_event_schedule_outbox` in the SAME transaction
    ///   that advances `next_fire_at_ms` and `last_fired_at_ms`.
    /// - Returns ALL unacknowledged outbox occurrences until [`Self::ack_occurrence`] is called.
    pub fn poll_due_occurrences(&self, now_ms: i64) -> Result<Vec<DueOccurrence>> {
        let mut conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        store::poll_due_occurrences(&mut conn, now_ms)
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

    /// Returns whether `(owner_id, installation_id, route_id)` has an explicitly associated
    /// filter rule.
    pub fn has_filter_rule_for_route(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
        Ok(store::find_filter_rule_by_route(&conn, owner_id, installation_id, route_id)?.is_some())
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
        let (rule_opt, eligible) = {
            let conn = self.conn.lock().expect("scheduled_events mutex poisoned");
            let rule =
                store::find_filter_rule_by_route(&conn, owner_id, installation_id, route_id)?;
            if rule.is_none() {
                return Ok(RouteFilterDecision::NotFiltered);
            }
            let eligible = store::is_delivery_eligible(&conn, owner_id, installation_id)?;
            (rule, eligible)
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
