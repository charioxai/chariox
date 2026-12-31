use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::cron::{advance_interval_coalesced, rearm_interval_future, CronSchedule};
use super::{DueOccurrence, Result, ScheduledEventError};

/// Persisted schedule record in `app_event_schedules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventScheduleRecord {
    pub owner_id: String,
    pub installation_id: String,
    pub schedule_id: String,
    pub event_name: String,
    pub cron_expr: Option<String>,
    pub interval_ms: Option<i64>,
    pub enabled: bool,
    /// Reserved Stage 2 developer entitlement attestation metadata slot.
    pub attestation_ref: Option<String>,
    pub next_fire_at_ms: i64,
    pub last_fired_at_ms: Option<i64>,
    pub missed_fires: u64,
    pub created_at_ms: i64,
}

/// Persisted deterministic event filter rule in `app_event_filter_rules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventFilterRuleRecord {
    pub owner_id: String,
    pub installation_id: String,
    pub rule_id: String,
    /// Explicit inbox route associated with this filter rule (never inferred from route ID prefixes).
    pub route_id: Option<String>,
    /// Durable route instance ID bound to this rule so a reused `route_id` never inherits a stale rule.
    pub route_instance_id: Option<String>,
    /// True while initial filter-route activation (unpause) has not yet committed, allowing safe resume.
    pub pending_activation: bool,
    pub source_event: String,
    pub target_event: String,
    pub filter_json: String,
    pub enabled: bool,
    /// Reserved Stage 2 developer entitlement attestation metadata slot.
    pub attestation_ref: Option<String>,
    pub created_at_ms: i64,
}

/// Kernel installation lifecycle eligibility, tracked independently of subscription/entitlement standing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleStanding {
    Allowed,
    UserStopped,
    Refused,
    Quarantined,
}

impl LifecycleStanding {
    pub fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::UserStopped => "user_stopped",
            Self::Refused => "refused",
            Self::Quarantined => "quarantined",
        }
    }

    pub fn parse(raw: &str) -> rusqlite::Result<Self> {
        match raw {
            "allowed" => Ok(Self::Allowed),
            "user_stopped" => Ok(Self::UserStopped),
            "refused" => Ok(Self::Refused),
            "quarantined" => Ok(Self::Quarantined),
            other => Err(rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("invalid lifecycle_standing: {other}"),
                )),
            )),
        }
    }
}

/// Durable subscription standing and independent lifecycle eligibility for `(owner_id, installation_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionStanding {
    pub owner_id: String,
    pub installation_id: String,
    /// Authoritative subscription/entitlement standing (`true` = active, `false` = revoked).
    pub active: bool,
    /// Kernel installation lifecycle eligibility, independent of `active`.
    pub lifecycle_standing: LifecycleStanding,
    pub updated_at_ms: i64,
}

impl SubscriptionStanding {
    /// Effective delivery eligibility requires BOTH active subscription standing AND allowed lifecycle.
    pub fn is_eligible(&self) -> bool {
        self.active && self.lifecycle_standing.is_allowed()
    }
}

/// Terminal failure record stored when an outbox occurrence cannot be delivered due to a
/// non-retryable payload/schema incompatibility (e.g. after an App release schema change).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxTerminalFailure {
    pub owner_id: String,
    pub installation_id: String,
    pub occurrence_id: String,
    pub schedule_id: String,
    pub reason: String,
    pub settled_at_ms: i64,
}

pub(super) struct UpsertScheduleRow<'a> {
    pub owner_id: &'a str,
    pub installation_id: &'a str,
    pub schedule_id: &'a str,
    pub event_name: &'a str,
    pub cron_expr: Option<&'a str>,
    pub interval_ms: Option<i64>,
    pub enabled: bool,
    pub attestation_ref: Option<&'a str>,
    pub next_fire_at_ms: i64,
    pub now_ms: i64,
    pub max_per_installation: usize,
}

pub(super) struct UpsertFilterRuleRow<'a> {
    pub owner_id: &'a str,
    pub installation_id: &'a str,
    pub rule_id: &'a str,
    pub route_id: Option<&'a str>,
    pub route_instance_id: Option<&'a str>,
    pub pending_activation: bool,
    pub source_event: &'a str,
    pub target_event: &'a str,
    pub filter_json: &'a str,
    pub enabled: bool,
    pub attestation_ref: Option<&'a str>,
    pub now_ms: i64,
    pub max_per_installation: usize,
}

pub fn create_tables_sql() -> &'static str {
    "CREATE TABLE IF NOT EXISTS app_event_schedules (
        owner_id TEXT NOT NULL,
        installation_id TEXT NOT NULL,
        schedule_id TEXT NOT NULL,
        event_name TEXT NOT NULL,
        cron_expr TEXT,
        interval_ms INTEGER,
        enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
        attestation_ref TEXT,
        next_fire_at_ms INTEGER NOT NULL,
        last_fired_at_ms INTEGER,
        missed_fires INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL,
        PRIMARY KEY (owner_id, installation_id, schedule_id),
        CHECK ((cron_expr IS NOT NULL AND interval_ms IS NULL)
            OR (cron_expr IS NULL AND interval_ms IS NOT NULL))
    );
    CREATE INDEX IF NOT EXISTS idx_app_event_schedules_due
        ON app_event_schedules (enabled, next_fire_at_ms);

    CREATE TABLE IF NOT EXISTS app_event_schedule_outbox (
        owner_id TEXT NOT NULL,
        installation_id TEXT NOT NULL,
        occurrence_id TEXT NOT NULL,
        schedule_id TEXT NOT NULL,
        event_name TEXT NOT NULL,
        slot_ms INTEGER NOT NULL,
        missed_fires_in_gap INTEGER NOT NULL,
        total_missed_fires INTEGER NOT NULL,
        missed_fires_truncated INTEGER NOT NULL DEFAULT 0 CHECK (missed_fires_truncated IN (0, 1)),
        next_fire_at_ms INTEGER NOT NULL,
        payload_json TEXT NOT NULL,
        attestation_ref TEXT,
        created_at_ms INTEGER NOT NULL,
        acked_at_ms INTEGER,
        terminal_failure_reason TEXT,
        PRIMARY KEY (owner_id, installation_id, occurrence_id)
    );
    CREATE INDEX IF NOT EXISTS idx_app_event_schedule_outbox_pending
        ON app_event_schedule_outbox (acked_at_ms, slot_ms, owner_id, installation_id, schedule_id);

    CREATE TABLE IF NOT EXISTS app_event_filter_rules (
        owner_id TEXT NOT NULL,
        installation_id TEXT NOT NULL,
        rule_id TEXT NOT NULL,
        route_id TEXT,
        route_instance_id TEXT,
        pending_activation INTEGER NOT NULL DEFAULT 0 CHECK (pending_activation IN (0, 1)),
        source_event TEXT NOT NULL,
        target_event TEXT NOT NULL,
        filter_json TEXT NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
        attestation_ref TEXT,
        created_at_ms INTEGER NOT NULL,
        PRIMARY KEY (owner_id, installation_id, rule_id)
    );
    CREATE INDEX IF NOT EXISTS idx_app_event_filter_rules_source
        ON app_event_filter_rules (owner_id, source_event, enabled);
    CREATE UNIQUE INDEX IF NOT EXISTS idx_app_event_filter_rules_route
        ON app_event_filter_rules (owner_id, installation_id, route_id)
        WHERE route_id IS NOT NULL;

    CREATE TABLE IF NOT EXISTS app_event_subscriptions (
        owner_id TEXT NOT NULL,
        installation_id TEXT NOT NULL,
        active INTEGER NOT NULL CHECK (active IN (0, 1)),
        lifecycle_standing TEXT NOT NULL DEFAULT 'allowed'
            CHECK (lifecycle_standing IN ('allowed', 'user_stopped', 'refused', 'quarantined')),
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (owner_id, installation_id)
    );"
}

pub(super) fn configure_connection(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

pub(super) fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(create_tables_sql())?;
    Ok(())
}

pub(super) fn get_subscription_standing(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<Option<SubscriptionStanding>> {
    conn.query_row(
        "SELECT owner_id, installation_id, active, lifecycle_standing, updated_at_ms
         FROM app_event_subscriptions
         WHERE owner_id = ?1 AND installation_id = ?2",
        params![owner_id, installation_id],
        |row| {
            let lifecycle_raw: String = row.get(3)?;
            Ok(SubscriptionStanding {
                owner_id: row.get(0)?,
                installation_id: row.get(1)?,
                active: row.get::<_, i64>(2)? != 0,
                lifecycle_standing: LifecycleStanding::parse(&lifecycle_raw)?,
                updated_at_ms: row.get(4)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn list_tracked_installations(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT owner_id, installation_id FROM app_event_schedules
         UNION
         SELECT owner_id, installation_id FROM app_event_schedule_outbox
         UNION
         SELECT owner_id, installation_id FROM app_event_filter_rules
         UNION
         SELECT owner_id, installation_id FROM app_event_subscriptions
         ORDER BY owner_id ASC, installation_id ASC",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(super) fn check_schedule_limit(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
    schedule_id: &str,
    max_per_installation: usize,
) -> Result<()> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM app_event_schedules
             WHERE owner_id = ?1 AND installation_id = ?2 AND schedule_id = ?3",
            params![owner_id, installation_id, schedule_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !exists {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM app_event_schedules
             WHERE owner_id = ?1 AND installation_id = ?2",
            params![owner_id, installation_id],
            |r| r.get(0),
        )?;
        if (count as usize) >= max_per_installation {
            return Err(ScheduledEventError::ScheduleLimitExceeded {
                max: max_per_installation,
            });
        }
    }
    Ok(())
}

pub(super) fn check_filter_rule_limit(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
    rule_id: &str,
    max_per_installation: usize,
) -> Result<()> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM app_event_filter_rules
             WHERE owner_id = ?1 AND installation_id = ?2 AND rule_id = ?3",
            params![owner_id, installation_id, rule_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !exists {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM app_event_filter_rules
             WHERE owner_id = ?1 AND installation_id = ?2",
            params![owner_id, installation_id],
            |r| r.get(0),
        )?;
        if (count as usize) >= max_per_installation {
            return Err(ScheduledEventError::FilterRuleLimitExceeded {
                max: max_per_installation,
            });
        }
    }
    Ok(())
}

pub(super) fn is_subscription_active(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<bool> {
    let active: Option<i64> = conn
        .query_row(
            "SELECT active FROM app_event_subscriptions WHERE owner_id = ?1 AND installation_id = ?2",
            params![owner_id, installation_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(active == Some(1))
}

pub(super) fn is_delivery_eligible(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<bool> {
    Ok(get_subscription_standing(conn, owner_id, installation_id)?
        .is_some_and(|standing| standing.is_eligible()))
}

pub(super) fn set_subscription_active(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    active: bool,
    now_ms: i64,
) -> Result<SubscriptionStanding> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing = get_subscription_standing(&tx, owner_id, installation_id)?;
    let was_eligible = existing
        .as_ref()
        .is_some_and(SubscriptionStanding::is_eligible);
    let lifecycle_standing = existing
        .as_ref()
        .map_or(LifecycleStanding::Allowed, |s| s.lifecycle_standing);

    tx.execute(
        "INSERT INTO app_event_subscriptions (owner_id, installation_id, active, lifecycle_standing, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(owner_id, installation_id) DO UPDATE SET
             active = excluded.active,
             updated_at_ms = excluded.updated_at_ms",
        params![
            owner_id,
            installation_id,
            i64::from(active),
            lifecycle_standing.as_str(),
            now_ms,
        ],
    )?;

    let updated = SubscriptionStanding {
        owner_id: owner_id.to_string(),
        installation_id: installation_id.to_string(),
        active,
        lifecycle_standing,
        updated_at_ms: now_ms,
    };

    // When effective eligibility transitions from false -> true, advance any stale
    // next_fire_at_ms <= now_ms to the next future slot without emitting a catch-up burst.
    if updated.is_eligible() && !was_eligible {
        rearm_stale_schedules_in_tx(&tx, owner_id, installation_id, now_ms)?;
    }

    tx.commit()?;
    Ok(updated)
}

pub(super) fn set_lifecycle_standing(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    lifecycle_standing: LifecycleStanding,
    default_subscription_active: bool,
    now_ms: i64,
) -> Result<SubscriptionStanding> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing = get_subscription_standing(&tx, owner_id, installation_id)?;
    let was_eligible = existing
        .as_ref()
        .is_some_and(SubscriptionStanding::is_eligible);
    let active = existing
        .as_ref()
        .map_or(default_subscription_active, |s| s.active);

    tx.execute(
        "INSERT INTO app_event_subscriptions (owner_id, installation_id, active, lifecycle_standing, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(owner_id, installation_id) DO UPDATE SET
             lifecycle_standing = excluded.lifecycle_standing,
             updated_at_ms = excluded.updated_at_ms",
        params![
            owner_id,
            installation_id,
            i64::from(active),
            lifecycle_standing.as_str(),
            now_ms,
        ],
    )?;

    let updated = SubscriptionStanding {
        owner_id: owner_id.to_string(),
        installation_id: installation_id.to_string(),
        active,
        lifecycle_standing,
        updated_at_ms: now_ms,
    };

    if updated.is_eligible() && !was_eligible {
        rearm_stale_schedules_in_tx(&tx, owner_id, installation_id, now_ms)?;
    }

    tx.commit()?;
    Ok(updated)
}

pub(super) fn upsert_schedule(
    conn: &mut Connection,
    row: UpsertScheduleRow<'_>,
) -> Result<EventScheduleRecord> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = tx
        .query_row(
            "SELECT 1 FROM app_event_schedules
             WHERE owner_id = ?1 AND installation_id = ?2 AND schedule_id = ?3",
            params![row.owner_id, row.installation_id, row.schedule_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();

    if !exists {
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM app_event_schedules
             WHERE owner_id = ?1 AND installation_id = ?2",
            params![row.owner_id, row.installation_id],
            |r| r.get(0),
        )?;
        if (count as usize) >= row.max_per_installation {
            return Err(ScheduledEventError::ScheduleLimitExceeded {
                max: row.max_per_installation,
            });
        }
    } else if row.enabled {
        let other_enabled: i64 = tx.query_row(
            "SELECT COUNT(*) FROM app_event_schedules
             WHERE owner_id = ?1 AND installation_id = ?2 AND enabled = 1 AND schedule_id != ?3",
            params![row.owner_id, row.installation_id, row.schedule_id],
            |r| r.get(0),
        )?;
        if (other_enabled as usize) >= row.max_per_installation {
            return Err(ScheduledEventError::ScheduleLimitExceeded {
                max: row.max_per_installation,
            });
        }
    }

    tx.execute(
        "INSERT INTO app_event_schedules (
            owner_id, installation_id, schedule_id, event_name,
            cron_expr, interval_ms, enabled,
            attestation_ref, next_fire_at_ms, last_fired_at_ms, missed_fires, created_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, 0, ?10)
         ON CONFLICT(owner_id, installation_id, schedule_id) DO UPDATE SET
            event_name = excluded.event_name,
            cron_expr = excluded.cron_expr,
            interval_ms = excluded.interval_ms,
            enabled = excluded.enabled,
            attestation_ref = excluded.attestation_ref,
            next_fire_at_ms = excluded.next_fire_at_ms",
        params![
            row.owner_id,
            row.installation_id,
            row.schedule_id,
            row.event_name,
            row.cron_expr,
            row.interval_ms,
            i64::from(row.enabled),
            row.attestation_ref,
            row.next_fire_at_ms,
            row.now_ms,
        ],
    )?;

    let saved = get_schedule_in_tx(&tx, row.owner_id, row.installation_id, row.schedule_id)?;
    tx.commit()?;
    Ok(saved)
}

pub(super) fn set_schedule_enabled(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    schedule_id: &str,
    enabled: bool,
    now_ms: i64,
) -> Result<EventScheduleRecord> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing = get_schedule_in_tx(&tx, owner_id, installation_id, schedule_id)?;
    let next_fire = if enabled && !existing.enabled && existing.next_fire_at_ms <= now_ms {
        rearm_one_schedule_future(&existing, now_ms)?
    } else {
        existing.next_fire_at_ms
    };
    tx.execute(
        "UPDATE app_event_schedules
         SET enabled = ?1, next_fire_at_ms = ?2
         WHERE owner_id = ?3 AND installation_id = ?4 AND schedule_id = ?5",
        params![
            i64::from(enabled),
            next_fire,
            owner_id,
            installation_id,
            schedule_id,
        ],
    )?;
    let updated = get_schedule_in_tx(&tx, owner_id, installation_id, schedule_id)?;
    tx.commit()?;
    Ok(updated)
}

pub(super) fn list_schedules(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<Vec<EventScheduleRecord>> {
    let mut stmt = conn.prepare(
        "SELECT owner_id, installation_id, schedule_id, event_name,
                cron_expr, interval_ms, enabled,
                attestation_ref, next_fire_at_ms, last_fired_at_ms, missed_fires, created_at_ms
         FROM app_event_schedules
         WHERE owner_id = ?1 AND installation_id = ?2
         ORDER BY created_at_ms ASC, schedule_id ASC",
    )?;
    let rows = stmt.query_map(params![owner_id, installation_id], parse_schedule_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(super) fn remove_schedule(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    schedule_id: &str,
) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM app_event_schedule_outbox
         WHERE owner_id = ?1 AND installation_id = ?2 AND schedule_id = ?3",
        params![owner_id, installation_id, schedule_id],
    )?;
    let deleted = tx.execute(
        "DELETE FROM app_event_schedules
         WHERE owner_id = ?1 AND installation_id = ?2 AND schedule_id = ?3",
        params![owner_id, installation_id, schedule_id],
    )?;
    if deleted == 0 {
        return Err(ScheduledEventError::ScheduleNotFound);
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn has_schedule_state(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<bool> {
    let has_schedule: bool = conn
        .query_row(
            "SELECT 1 FROM app_event_schedules
             WHERE owner_id = ?1 AND installation_id = ?2
             LIMIT 1",
            params![owner_id, installation_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if has_schedule {
        return Ok(true);
    }
    let has_outbox: bool = conn
        .query_row(
            "SELECT 1 FROM app_event_schedule_outbox
             WHERE owner_id = ?1 AND installation_id = ?2 AND acked_at_ms IS NULL
             LIMIT 1",
            params![owner_id, installation_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok(has_outbox)
}

pub(super) fn has_due_or_pending_work(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
    now_ms: i64,
) -> Result<bool> {
    let has_due_schedule: bool = conn
        .query_row(
            "SELECT 1 FROM app_event_schedules
             WHERE owner_id = ?1 AND installation_id = ?2 AND enabled = 1 AND next_fire_at_ms <= ?3
             LIMIT 1",
            params![owner_id, installation_id, now_ms],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if has_due_schedule {
        return Ok(true);
    }
    let has_pending_outbox: bool = conn
        .query_row(
            "SELECT 1 FROM app_event_schedule_outbox
             WHERE owner_id = ?1 AND installation_id = ?2 AND acked_at_ms IS NULL
             LIMIT 1",
            params![owner_id, installation_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok(has_pending_outbox)
}

/// Reconciles an installation's durable schedules and unacknowledged outbox rows against its
/// active signed release's `capabilities.schedules` grant (`allowed_events` + `max_schedules`):
/// - When `allowed_events` is `None` or `max_schedules == 0`, disables every enabled schedule and
///   terminally settles any unacked outbox rows as `schedule_capability_revoked`.
/// - When `allowed_events` is `Some(allowed)`, disables any schedule whose `event_name` is no
///   longer in `allowed` (settling its unacked outbox rows as `schedule_event_undeclared`), and
///   keeps at most the earliest `max_schedules` remaining enabled schedules in deterministic
///   `(created_at_ms ASC, schedule_id ASC)` order, disabling any excess (settling their unacked
///   outbox rows as `schedule_cap_exceeded`).
pub(super) fn reconcile_installation_schedule_grant(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    allowed_events: Option<&HashSet<String>>,
    max_schedules: usize,
    now_ms: i64,
) -> Result<usize> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut disabled = 0usize;

    match allowed_events {
        None => {
            disabled = tx.execute(
                "UPDATE app_event_schedules
                 SET enabled = 0
                 WHERE owner_id = ?1 AND installation_id = ?2 AND enabled = 1",
                params![owner_id, installation_id],
            )?;
            tx.execute(
                "UPDATE app_event_schedule_outbox
                 SET acked_at_ms = ?1, terminal_failure_reason = 'schedule_capability_revoked'
                 WHERE owner_id = ?2 AND installation_id = ?3 AND acked_at_ms IS NULL",
                params![now_ms, owner_id, installation_id],
            )?;
        }
        Some(_) if max_schedules == 0 => {
            disabled = tx.execute(
                "UPDATE app_event_schedules
                 SET enabled = 0
                 WHERE owner_id = ?1 AND installation_id = ?2 AND enabled = 1",
                params![owner_id, installation_id],
            )?;
            tx.execute(
                "UPDATE app_event_schedule_outbox
                 SET acked_at_ms = ?1, terminal_failure_reason = 'schedule_cap_exceeded'
                 WHERE owner_id = ?2 AND installation_id = ?3 AND acked_at_ms IS NULL",
                params![now_ms, owner_id, installation_id],
            )?;
        }
        Some(allowed) => {
            let enabled_rows: Vec<(String, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT schedule_id, event_name
                     FROM app_event_schedules
                     WHERE owner_id = ?1 AND installation_id = ?2 AND enabled = 1
                     ORDER BY created_at_ms ASC, schedule_id ASC",
                )?;
                let rows = stmt.query_map(params![owner_id, installation_id], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
                let mut list = Vec::new();
                for row in rows {
                    list.push(row?);
                }
                list
            };

            let mut kept_ids = HashSet::new();
            let mut cap_exceeded_ids = HashSet::new();
            for (schedule_id, event_name) in enabled_rows {
                let reason = if !allowed.contains(&event_name) {
                    Some("schedule_event_undeclared")
                } else if kept_ids.len() >= max_schedules {
                    cap_exceeded_ids.insert(schedule_id.clone());
                    Some("schedule_cap_exceeded")
                } else {
                    kept_ids.insert(schedule_id.clone());
                    None
                };
                if let Some(reason) = reason {
                    let changed = tx.execute(
                        "UPDATE app_event_schedules
                         SET enabled = 0
                         WHERE owner_id = ?1 AND installation_id = ?2 AND schedule_id = ?3 AND enabled = 1",
                        params![owner_id, installation_id, schedule_id],
                    )?;
                    disabled += changed;
                    tx.execute(
                        "UPDATE app_event_schedule_outbox
                         SET acked_at_ms = ?1, terminal_failure_reason = ?2
                         WHERE owner_id = ?3 AND installation_id = ?4 AND schedule_id = ?5 AND acked_at_ms IS NULL",
                        params![now_ms, reason, owner_id, installation_id, schedule_id],
                    )?;
                }
            }

            // Settle any remaining unacked outbox rows whose event_name is no longer declared
            // or whose schedule exceeded `max_schedules`. Legitimate historical outbox rows of
            // previously-paused schedules whose event is still authorized are preserved so
            // at-least-once handoff/dedupe completes cleanly.
            let pending_outbox: Vec<(String, String, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT occurrence_id, schedule_id, event_name
                     FROM app_event_schedule_outbox
                     WHERE owner_id = ?1 AND installation_id = ?2 AND acked_at_ms IS NULL",
                )?;
                let rows = stmt.query_map(params![owner_id, installation_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
                let mut list = Vec::new();
                for row in rows {
                    list.push(row?);
                }
                list
            };
            for (occurrence_id, schedule_id, event_name) in pending_outbox {
                let reason = if !allowed.contains(&event_name) {
                    Some("schedule_event_undeclared")
                } else if cap_exceeded_ids.contains(&schedule_id) {
                    Some("schedule_cap_exceeded")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    tx.execute(
                        "UPDATE app_event_schedule_outbox
                         SET acked_at_ms = ?1, terminal_failure_reason = ?2
                         WHERE owner_id = ?3 AND installation_id = ?4 AND occurrence_id = ?5 AND acked_at_ms IS NULL",
                        params![now_ms, reason, owner_id, installation_id, occurrence_id],
                    )?;
                }
            }
        }
    }

    tx.commit()?;
    Ok(disabled)
}

pub(super) fn remove_installation(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM app_event_schedule_outbox WHERE owner_id = ?1 AND installation_id = ?2",
        params![owner_id, installation_id],
    )?;
    tx.execute(
        "DELETE FROM app_event_schedules WHERE owner_id = ?1 AND installation_id = ?2",
        params![owner_id, installation_id],
    )?;
    tx.execute(
        "DELETE FROM app_event_filter_rules WHERE owner_id = ?1 AND installation_id = ?2",
        params![owner_id, installation_id],
    )?;
    tx.execute(
        "DELETE FROM app_event_subscriptions WHERE owner_id = ?1 AND installation_id = ?2",
        params![owner_id, installation_id],
    )?;
    tx.commit()?;
    Ok(())
}

/// Atomically advances due schedules (strictly gated by authoritative `app_event_subscriptions.active = 1`
/// and `lifecycle_standing = 'allowed'`), skipping any installations in `excluded` (e.g. those with
/// transient installation lookup failures), persists every due occurrence into
/// `app_event_schedule_outbox` in the SAME transaction, and returns all unacknowledged outbox
/// occurrences for non-excluded active installations.
pub(super) fn poll_due_occurrences(
    conn: &mut Connection,
    now_ms: i64,
    excluded: &HashSet<(String, String)>,
) -> Result<Vec<DueOccurrence>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let due_records = {
        let mut stmt = tx.prepare(
            "SELECT s.owner_id, s.installation_id, s.schedule_id, s.event_name,
                    s.cron_expr, s.interval_ms, s.enabled,
                    s.attestation_ref, s.next_fire_at_ms, s.last_fired_at_ms, s.missed_fires, s.created_at_ms
             FROM app_event_schedules s
             INNER JOIN app_event_subscriptions sub
               ON sub.owner_id = s.owner_id AND sub.installation_id = s.installation_id
             WHERE s.enabled = 1
               AND sub.active = 1
               AND sub.lifecycle_standing = 'allowed'
               AND s.next_fire_at_ms <= ?1
             ORDER BY s.next_fire_at_ms ASC, s.owner_id ASC, s.installation_id ASC, s.schedule_id ASC",
        )?;
        let rows = stmt.query_map(params![now_ms], parse_schedule_row)?;
        let mut list = Vec::new();
        for row in rows {
            let rec = row?;
            if !excluded.contains(&(rec.owner_id.clone(), rec.installation_id.clone())) {
                list.push(rec);
            }
        }
        list
    };

    for rec in due_records {
        let advanced = if let Some(interval_ms) = rec.interval_ms {
            advance_interval_coalesced(rec.next_fire_at_ms, interval_ms, now_ms)?
        } else if let Some(cron_expr) = &rec.cron_expr {
            let parsed = CronSchedule::parse(cron_expr)?;
            parsed.advance_coalesced(rec.next_fire_at_ms, now_ms)?
        } else {
            return Err(ScheduledEventError::InvalidSchedule(
                "schedule missing both cron_expr and interval_ms".to_string(),
            ));
        };

        let total_missed = rec
            .missed_fires
            .saturating_add(advanced.missed_fires_in_gap);
        let occurrence_id = format!("sched:{}:{}", rec.schedule_id, advanced.slot_ms);
        let payload = build_schedule_payload(
            &rec.schedule_id,
            &occurrence_id,
            &rec.event_name,
            advanced.slot_ms,
            now_ms,
            advanced.missed_fires_in_gap,
            total_missed,
            advanced.missed_fires_truncated,
        );
        let payload_json = payload.to_string();

        // Persist the due occurrence in the durable outbox BEFORE advancing the schedule
        // in the SAME transaction so a crash before dispatch never loses the occurrence.
        tx.execute(
            "INSERT OR IGNORE INTO app_event_schedule_outbox (
                owner_id, installation_id, occurrence_id, schedule_id, event_name,
                slot_ms, missed_fires_in_gap, total_missed_fires, missed_fires_truncated,
                next_fire_at_ms, payload_json, attestation_ref, created_at_ms, acked_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL)",
            params![
                rec.owner_id,
                rec.installation_id,
                occurrence_id,
                rec.schedule_id,
                rec.event_name,
                advanced.slot_ms,
                advanced.missed_fires_in_gap as i64,
                total_missed as i64,
                i64::from(advanced.missed_fires_truncated),
                advanced.next_fire_at_ms,
                payload_json,
                rec.attestation_ref,
                now_ms,
            ],
        )?;

        tx.execute(
            "UPDATE app_event_schedules
             SET next_fire_at_ms = ?1,
                 last_fired_at_ms = ?2,
                 missed_fires = ?3
             WHERE owner_id = ?4 AND installation_id = ?5 AND schedule_id = ?6",
            params![
                advanced.next_fire_at_ms,
                advanced.slot_ms,
                total_missed as i64,
                rec.owner_id,
                rec.installation_id,
                rec.schedule_id,
            ],
        )?;
    }

    let occurrences: Vec<DueOccurrence> = list_pending_outbox_in_tx(&tx)?
        .into_iter()
        .filter(|occ| !excluded.contains(&(occ.owner_id.clone(), occ.installation_id.clone())))
        .collect();
    tx.commit()?;
    Ok(occurrences)
}

pub(super) fn list_pending_occurrences(conn: &Connection) -> Result<Vec<DueOccurrence>> {
    list_pending_outbox_in_conn(conn)
}

pub(super) fn ack_occurrence(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    occurrence_id: &str,
    acked_at_ms: i64,
) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE app_event_schedule_outbox
         SET acked_at_ms = ?1
         WHERE owner_id = ?2 AND installation_id = ?3 AND occurrence_id = ?4 AND acked_at_ms IS NULL",
        params![acked_at_ms, owner_id, installation_id, occurrence_id],
    )?;
    Ok(changed > 0)
}

pub(super) fn settle_occurrence_failed(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    occurrence_id: &str,
    reason: &str,
    settled_at_ms: i64,
) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE app_event_schedule_outbox
         SET acked_at_ms = ?1, terminal_failure_reason = ?2
         WHERE owner_id = ?3 AND installation_id = ?4 AND occurrence_id = ?5 AND acked_at_ms IS NULL",
        params![settled_at_ms, reason, owner_id, installation_id, occurrence_id],
    )?;
    Ok(changed > 0)
}

pub(super) fn list_terminal_failed_occurrences(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<Vec<OutboxTerminalFailure>> {
    let mut stmt = conn.prepare(
        "SELECT owner_id, installation_id, occurrence_id, schedule_id, terminal_failure_reason, acked_at_ms
         FROM app_event_schedule_outbox
         WHERE owner_id = ?1 AND installation_id = ?2 AND terminal_failure_reason IS NOT NULL
         ORDER BY acked_at_ms ASC, occurrence_id ASC",
    )?;
    let rows = stmt.query_map(params![owner_id, installation_id], |row| {
        Ok(OutboxTerminalFailure {
            owner_id: row.get(0)?,
            installation_id: row.get(1)?,
            occurrence_id: row.get(2)?,
            schedule_id: row.get(3)?,
            reason: row.get(4)?,
            settled_at_ms: row.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn list_pending_outbox_in_tx(tx: &rusqlite::Transaction<'_>) -> Result<Vec<DueOccurrence>> {
    list_pending_outbox_in_conn(tx)
}

fn list_pending_outbox_in_conn(conn: &Connection) -> Result<Vec<DueOccurrence>> {
    let mut stmt = conn.prepare(
        "SELECT o.occurrence_id, o.owner_id, o.installation_id, o.schedule_id, o.event_name,
                o.slot_ms, o.missed_fires_in_gap, o.total_missed_fires, o.missed_fires_truncated,
                o.next_fire_at_ms, o.payload_json, o.attestation_ref
         FROM app_event_schedule_outbox o
         INNER JOIN app_event_subscriptions sub
           ON sub.owner_id = o.owner_id AND sub.installation_id = o.installation_id
         WHERE o.acked_at_ms IS NULL
           AND sub.active = 1
           AND sub.lifecycle_standing = 'allowed'
         ORDER BY o.slot_ms ASC, o.owner_id ASC, o.installation_id ASC, o.schedule_id ASC, o.occurrence_id ASC",
    )?;
    let rows = stmt.query_map([], parse_outbox_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_schedule_payload(
    schedule_id: &str,
    occurrence_id: &str,
    event_name: &str,
    slot_ms: i64,
    fired_at_ms: i64,
    missed_fires_in_gap: u64,
    total_missed_fires: u64,
    missed_fires_truncated: bool,
) -> Value {
    json!({
        "scheduleId": schedule_id,
        "occurrenceId": occurrence_id,
        "eventName": event_name,
        "slotMs": slot_ms,
        "firedAtMs": fired_at_ms,
        "missedFires": missed_fires_in_gap,
        "totalMissedFires": total_missed_fires,
        "missedFiresTruncated": missed_fires_truncated,
    })
}

pub(super) fn upsert_filter_rule(
    conn: &mut Connection,
    row: UpsertFilterRuleRow<'_>,
) -> Result<EventFilterRuleRecord> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = tx
        .query_row(
            "SELECT 1 FROM app_event_filter_rules
             WHERE owner_id = ?1 AND installation_id = ?2 AND rule_id = ?3",
            params![row.owner_id, row.installation_id, row.rule_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();

    if !exists {
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM app_event_filter_rules
             WHERE owner_id = ?1 AND installation_id = ?2",
            params![row.owner_id, row.installation_id],
            |r| r.get(0),
        )?;
        if (count as usize) >= row.max_per_installation {
            return Err(ScheduledEventError::FilterRuleLimitExceeded {
                max: row.max_per_installation,
            });
        }
    }

    tx.execute(
        "INSERT INTO app_event_filter_rules (
            owner_id, installation_id, rule_id, route_id, route_instance_id, pending_activation,
            source_event, target_event, filter_json, enabled, attestation_ref, created_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(owner_id, installation_id, rule_id) DO UPDATE SET
            route_id = COALESCE(excluded.route_id, app_event_filter_rules.route_id),
            route_instance_id = COALESCE(excluded.route_instance_id, app_event_filter_rules.route_instance_id),
            pending_activation = excluded.pending_activation,
            source_event = excluded.source_event,
            target_event = excluded.target_event,
            filter_json = excluded.filter_json,
            enabled = excluded.enabled,
            attestation_ref = excluded.attestation_ref",
        params![
            row.owner_id,
            row.installation_id,
            row.rule_id,
            row.route_id,
            row.route_instance_id,
            i64::from(row.pending_activation),
            row.source_event,
            row.target_event,
            row.filter_json,
            i64::from(row.enabled),
            row.attestation_ref,
            row.now_ms,
        ],
    )?;

    let saved = tx
        .query_row(
            "SELECT owner_id, installation_id, rule_id, route_id, route_instance_id,
                    pending_activation, source_event, target_event,
                    filter_json, enabled, attestation_ref, created_at_ms
             FROM app_event_filter_rules
             WHERE owner_id = ?1 AND installation_id = ?2 AND rule_id = ?3",
            params![row.owner_id, row.installation_id, row.rule_id],
            parse_filter_rule_row,
        )
        .optional()?
        .ok_or(ScheduledEventError::FilterRuleNotFound)?;
    tx.commit()?;
    Ok(saved)
}

pub(super) fn mark_filter_rule_activated(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    rule_id: &str,
) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE app_event_filter_rules
         SET pending_activation = 0
         WHERE owner_id = ?1 AND installation_id = ?2 AND rule_id = ?3 AND pending_activation = 1",
        params![owner_id, installation_id, rule_id],
    )?;
    Ok(changed > 0)
}

pub(super) fn list_filter_rules(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<Vec<EventFilterRuleRecord>> {
    let mut stmt = conn.prepare(
        "SELECT owner_id, installation_id, rule_id, route_id, route_instance_id,
                pending_activation, source_event, target_event,
                filter_json, enabled, attestation_ref, created_at_ms
         FROM app_event_filter_rules
         WHERE owner_id = ?1 AND installation_id = ?2
         ORDER BY created_at_ms ASC, rule_id ASC",
    )?;
    let rows = stmt.query_map(params![owner_id, installation_id], parse_filter_rule_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(super) fn find_filter_rule_by_route(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
) -> Result<Option<EventFilterRuleRecord>> {
    conn.query_row(
        "SELECT owner_id, installation_id, rule_id, route_id, route_instance_id,
                pending_activation, source_event, target_event,
                filter_json, enabled, attestation_ref, created_at_ms
         FROM app_event_filter_rules
         WHERE owner_id = ?1 AND installation_id = ?2 AND route_id = ?3",
        params![owner_id, installation_id, route_id],
        parse_filter_rule_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn delete_filter_rule_by_route(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
) -> Result<bool> {
    let changed = conn.execute(
        "DELETE FROM app_event_filter_rules
         WHERE owner_id = ?1 AND installation_id = ?2 AND route_id = ?3",
        params![owner_id, installation_id, route_id],
    )?;
    Ok(changed > 0)
}

pub(super) fn delete_filter_rule_if_instance_mismatch(
    conn: &mut Connection,
    owner_id: &str,
    installation_id: &str,
    route_id: &str,
    current_instance_id: &str,
) -> Result<bool> {
    let changed = conn.execute(
        "DELETE FROM app_event_filter_rules
         WHERE owner_id = ?1 AND installation_id = ?2 AND route_id = ?3
           AND route_instance_id IS NOT NULL AND route_instance_id != ?4",
        params![owner_id, installation_id, route_id, current_instance_id],
    )?;
    Ok(changed > 0)
}

pub(super) fn list_eligible_filter_rules_for_event(
    conn: &Connection,
    owner_id: &str,
    source_event: &str,
) -> Result<Vec<EventFilterRuleRecord>> {
    let mut stmt = conn.prepare(
        "SELECT r.owner_id, r.installation_id, r.rule_id, r.route_id, r.route_instance_id,
                r.pending_activation, r.source_event, r.target_event,
                r.filter_json, r.enabled, r.attestation_ref, r.created_at_ms
         FROM app_event_filter_rules r
         INNER JOIN app_event_subscriptions sub
           ON sub.owner_id = r.owner_id AND sub.installation_id = r.installation_id
         WHERE r.owner_id = ?1
           AND r.source_event = ?2
           AND r.enabled = 1
           AND sub.active = 1
           AND sub.lifecycle_standing = 'allowed'
         ORDER BY r.installation_id ASC, r.rule_id ASC",
    )?;
    let rows = stmt.query_map(params![owner_id, source_event], parse_filter_rule_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn rearm_stale_schedules_in_tx(
    tx: &rusqlite::Transaction<'_>,
    owner_id: &str,
    installation_id: &str,
    now_ms: i64,
) -> Result<()> {
    let stale = {
        let mut stmt = tx.prepare(
            "SELECT owner_id, installation_id, schedule_id, event_name,
                    cron_expr, interval_ms, enabled,
                    attestation_ref, next_fire_at_ms, last_fired_at_ms, missed_fires, created_at_ms
             FROM app_event_schedules
             WHERE owner_id = ?1 AND installation_id = ?2 AND next_fire_at_ms <= ?3",
        )?;
        let rows = stmt.query_map(
            params![owner_id, installation_id, now_ms],
            parse_schedule_row,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        out
    };
    for rec in stale {
        let next_future = rearm_one_schedule_future(&rec, now_ms)?;
        tx.execute(
            "UPDATE app_event_schedules
             SET next_fire_at_ms = ?1
             WHERE owner_id = ?2 AND installation_id = ?3 AND schedule_id = ?4",
            params![
                next_future,
                rec.owner_id,
                rec.installation_id,
                rec.schedule_id
            ],
        )?;
    }
    Ok(())
}

fn rearm_one_schedule_future(rec: &EventScheduleRecord, now_ms: i64) -> Result<i64> {
    if let Some(interval_ms) = rec.interval_ms {
        rearm_interval_future(rec.next_fire_at_ms, interval_ms, now_ms)
    } else if let Some(cron_expr) = &rec.cron_expr {
        let parsed = CronSchedule::parse(cron_expr)?;
        parsed.next_after_ms(now_ms)
    } else {
        Err(ScheduledEventError::InvalidSchedule(
            "schedule missing cadence".to_string(),
        ))
    }
}

fn get_schedule_in_tx(
    tx: &rusqlite::Transaction<'_>,
    owner_id: &str,
    installation_id: &str,
    schedule_id: &str,
) -> Result<EventScheduleRecord> {
    tx.query_row(
        "SELECT owner_id, installation_id, schedule_id, event_name,
                cron_expr, interval_ms, enabled,
                attestation_ref, next_fire_at_ms, last_fired_at_ms, missed_fires, created_at_ms
         FROM app_event_schedules
         WHERE owner_id = ?1 AND installation_id = ?2 AND schedule_id = ?3",
        params![owner_id, installation_id, schedule_id],
        parse_schedule_row,
    )
    .optional()?
    .ok_or(ScheduledEventError::ScheduleNotFound)
}

fn parse_schedule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventScheduleRecord> {
    Ok(EventScheduleRecord {
        owner_id: row.get(0)?,
        installation_id: row.get(1)?,
        schedule_id: row.get(2)?,
        event_name: row.get(3)?,
        cron_expr: row.get(4)?,
        interval_ms: row.get(5)?,
        enabled: row.get::<_, i64>(6)? != 0,
        attestation_ref: row.get(7)?,
        next_fire_at_ms: row.get(8)?,
        last_fired_at_ms: row.get(9)?,
        missed_fires: row.get::<_, i64>(10)?.max(0) as u64,
        created_at_ms: row.get(11)?,
    })
}

fn parse_outbox_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DueOccurrence> {
    let payload_str: String = row.get(10)?;
    let payload: Value = serde_json::from_str(&payload_str).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(err))
    })?;
    Ok(DueOccurrence {
        occurrence_id: row.get(0)?,
        owner_id: row.get(1)?,
        installation_id: row.get(2)?,
        schedule_id: row.get(3)?,
        event_name: row.get(4)?,
        slot_ms: row.get(5)?,
        missed_fires_in_gap: row.get::<_, i64>(6)?.max(0) as u64,
        total_missed_fires: row.get::<_, i64>(7)?.max(0) as u64,
        missed_fires_truncated: row.get::<_, i64>(8)? != 0,
        next_fire_at_ms: row.get(9)?,
        payload,
        attestation_ref: row.get(11)?,
    })
}

const SCHEDULED_EVENT_OWNER_TABLES: &[&str] = &[
    "app_event_schedules",
    "app_event_schedule_outbox",
    "app_event_filter_rules",
    "app_event_subscriptions",
];

/// Re-owns every scheduled-event, outbox, filter-rule, and subscription-standing row
/// of `old_owner` to `new_owner` in one transaction. Idempotent: a second pass finds
/// nothing owned by `old_owner`. Any row `new_owner` already holds under the same key
/// wins without being overwritten.
pub(super) fn enroll_owner(
    conn: &mut Connection,
    old_owner: &str,
    new_owner: &str,
) -> Result<usize> {
    if old_owner == new_owner {
        return Ok(0);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut updated = 0usize;
    for table in SCHEDULED_EVENT_OWNER_TABLES {
        updated += tx.execute(
            &format!("UPDATE OR IGNORE {table} SET owner_id = ?1 WHERE owner_id = ?2"),
            params![new_owner, old_owner],
        )?;
    }
    tx.commit()?;
    Ok(updated)
}

fn parse_filter_rule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventFilterRuleRecord> {
    Ok(EventFilterRuleRecord {
        owner_id: row.get(0)?,
        installation_id: row.get(1)?,
        rule_id: row.get(2)?,
        route_id: row.get(3)?,
        route_instance_id: row.get(4)?,
        pending_activation: row.get::<_, i64>(5)? != 0,
        source_event: row.get(6)?,
        target_event: row.get(7)?,
        filter_json: row.get(8)?,
        enabled: row.get::<_, i64>(9)? != 0,
        attestation_ref: row.get(10)?,
        created_at_ms: row.get(11)?,
    })
}
