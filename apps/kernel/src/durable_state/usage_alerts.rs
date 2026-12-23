//! Durable person-set usage notification rules (row 537).
//! Every rule belongs to one owner and one target (either an agent or a provider account).
//! `triggered` transitions atomically on the single durable writer thread so crossing a threshold
//! emits at most one notification until the reading drops below the threshold or the rule changes.
use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::error::DaemonError;
use crate::local::{UsageAlertRule, UsageAlertTarget, UsageAlertUnit};
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::mpsc;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StoredUsageAlertRule {
    pub(crate) rule_id: String,
    pub(crate) owner_user_id: String,
    pub(crate) target: UsageAlertTarget,
    pub(crate) unit: UsageAlertUnit,
    pub(crate) threshold: f64,
    pub(crate) triggered: bool,
    pub(crate) updated_at_ms: u64,
}

impl StoredUsageAlertRule {
    pub(crate) fn to_public(&self) -> UsageAlertRule {
        UsageAlertRule {
            target: self.target.clone(),
            unit: self.unit,
            threshold: self.threshold,
        }
    }
}

pub(crate) fn rule_id_for_target(owner_user_id: &str, target: &UsageAlertTarget) -> String {
    match target {
        UsageAlertTarget::Agent {
            session_id,
            agent_id,
        } => format!(
            "agent:{}:{}:{}:{}:{}:{}",
            owner_user_id.len(),
            owner_user_id,
            session_id.len(),
            session_id,
            agent_id.len(),
            agent_id,
        ),
        UsageAlertTarget::Account {
            provider,
            profile_id,
        } => format!(
            "account:{}:{}:{}:{}:{}:{}",
            owner_user_id.len(),
            owner_user_id,
            provider.len(),
            provider,
            profile_id.len(),
            profile_id,
        ),
    }
}

#[derive(Debug)]
pub(super) enum UsageAlertOperation {
    Set {
        owner_user_id: String,
        target: UsageAlertTarget,
        unit: UsageAlertUnit,
        threshold: f64,
        at_ms: u64,
    },
    Clear {
        owner_user_id: String,
        target: UsageAlertTarget,
    },
    TryTrigger {
        rule_id: String,
        expected_updated_at_ms: u64,
        at_ms: u64,
    },
    ResetTriggered {
        rule_id: String,
        at_ms: u64,
    },
}

#[derive(Debug)]
pub(super) struct UsageAlertRequest {
    operation: UsageAlertOperation,
    response: mpsc::Sender<Result<bool, DaemonError>>,
}

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS usage_alert_rules (
            rule_id TEXT PRIMARY KEY,
            owner_user_id TEXT NOT NULL,
            scope TEXT NOT NULL,
            session_id TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            provider TEXT NOT NULL,
            profile_id TEXT NOT NULL,
            unit TEXT NOT NULL,
            threshold REAL NOT NULL,
            triggered INTEGER NOT NULL DEFAULT 0,
            updated_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS usage_alert_rules_owner
            ON usage_alert_rules (owner_user_id, scope);
        CREATE INDEX IF NOT EXISTS usage_alert_rules_session
            ON usage_alert_rules (session_id, agent_id);
        CREATE TRIGGER IF NOT EXISTS usage_alert_rules_session_deleted
        AFTER INSERT ON durable_state_events WHEN NEW.kind = 'session.deleted'
        BEGIN
            DELETE FROM usage_alert_rules WHERE scope = 'agent' AND session_id = NEW.subject_id;
        END;",
    )
}

pub(super) fn execute(connection: &mut Connection, request: UsageAlertRequest) {
    let outcome = execute_inner(connection, request.operation);
    let _ = request.response.send(outcome);
}

fn execute_inner(
    connection: &mut Connection,
    operation: UsageAlertOperation,
) -> Result<bool, DaemonError> {
    let map_err = |error: rusqlite::Error| DaemonError::LocalTransport {
        operation: "durable_state.usage_alerts",
        message: error.to_string(),
    };
    let tx = connection.transaction().map_err(map_err)?;
    let result = match operation {
        UsageAlertOperation::Set {
            owner_user_id,
            target,
            unit,
            threshold,
            at_ms,
        } => {
            let rule_id = rule_id_for_target(&owner_user_id, &target);
            let (scope, session_id, agent_id, provider, profile_id) = match &target {
                UsageAlertTarget::Agent {
                    session_id,
                    agent_id,
                } => ("agent", session_id.as_str(), agent_id.as_str(), "", ""),
                UsageAlertTarget::Account {
                    provider,
                    profile_id,
                } => ("account", "", "", provider.as_str(), profile_id.as_str()),
            };
            tx.execute(
                "INSERT INTO usage_alert_rules (
                    rule_id, owner_user_id, scope, session_id, agent_id,
                    provider, profile_id, unit, threshold, triggered, updated_at_ms
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)
                ON CONFLICT(rule_id) DO UPDATE SET
                    unit = excluded.unit,
                    threshold = excluded.threshold,
                    triggered = 0,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    rule_id,
                    owner_user_id,
                    scope,
                    session_id,
                    agent_id,
                    provider,
                    profile_id,
                    unit_to_str(unit),
                    threshold,
                    at_ms as i64,
                ],
            )
            .map_err(map_err)?;
            true
        }
        UsageAlertOperation::Clear {
            owner_user_id,
            target,
        } => {
            let rule_id = rule_id_for_target(&owner_user_id, &target);
            let removed = tx
                .execute(
                    "DELETE FROM usage_alert_rules WHERE rule_id = ?1",
                    params![rule_id],
                )
                .map_err(map_err)?;
            removed > 0
        }
        UsageAlertOperation::TryTrigger {
            rule_id,
            expected_updated_at_ms,
            at_ms,
        } => {
            let changed = tx
                .execute(
                    "UPDATE usage_alert_rules
                     SET triggered = 1, updated_at_ms = ?3
                     WHERE rule_id = ?1 AND triggered = 0 AND updated_at_ms = ?2",
                    params![rule_id, expected_updated_at_ms as i64, at_ms as i64],
                )
                .map_err(map_err)?;
            changed > 0
        }
        UsageAlertOperation::ResetTriggered { rule_id, at_ms } => {
            let changed = tx
                .execute(
                    "UPDATE usage_alert_rules
                     SET triggered = 0, updated_at_ms = ?2
                     WHERE rule_id = ?1 AND triggered = 1",
                    params![rule_id, at_ms as i64],
                )
                .map_err(map_err)?;
            changed > 0
        }
    };
    tx.commit().map_err(map_err)?;
    Ok(result)
}

/// A Room's alerts follow the Room. Alerts on a provider account stay with the machine,
/// as the account does.
pub(super) fn enroll_owner_in(
    tx: &rusqlite::Transaction<'_>,
    old: &str,
    new: &str,
    owned_rooms: &std::collections::BTreeSet<String>,
) -> rusqlite::Result<()> {
    let rules = tx
        .prepare(
            "SELECT rule_id, session_id, agent_id FROM usage_alert_rules
             WHERE owner_user_id = ?1 AND scope = 'agent'",
        )?
        .query_map([old], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
    for (rule_id, session_id, agent_id) in rules {
        if !owned_rooms.contains(&session_id) {
            continue;
        }
        let target = UsageAlertTarget::Agent {
            session_id,
            agent_id,
        };
        tx.execute(
            "UPDATE OR IGNORE usage_alert_rules SET rule_id = ?1, owner_user_id = ?2
             WHERE rule_id = ?3",
            params![rule_id_for_target(new, &target), new, rule_id],
        )?;
    }
    Ok(())
}

fn unit_to_str(unit: UsageAlertUnit) -> &'static str {
    match unit {
        UsageAlertUnit::PercentPerHour => "percent_per_hour",
        UsageAlertUnit::UsdPerHour => "usd_per_hour",
        UsageAlertUnit::WindowPercent => "window_percent",
        UsageAlertUnit::SpendUsd => "spend_usd",
    }
}

fn unit_from_str(value: &str) -> Option<UsageAlertUnit> {
    match value {
        "percent_per_hour" => Some(UsageAlertUnit::PercentPerHour),
        "usd_per_hour" => Some(UsageAlertUnit::UsdPerHour),
        "window_percent" => Some(UsageAlertUnit::WindowPercent),
        "spend_usd" => Some(UsageAlertUnit::SpendUsd),
        _ => None,
    }
}

fn row_to_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<StoredUsageAlertRule>> {
    let rule_id: String = row.get(0)?;
    let owner_user_id: String = row.get(1)?;
    let scope: String = row.get(2)?;
    let session_id: String = row.get(3)?;
    let agent_id: String = row.get(4)?;
    let provider: String = row.get(5)?;
    let profile_id: String = row.get(6)?;
    let unit_raw: String = row.get(7)?;
    let threshold: f64 = row.get(8)?;
    let triggered: i64 = row.get(9)?;
    let updated_at_ms: i64 = row.get(10)?;
    let Some(unit) = unit_from_str(&unit_raw) else {
        return Ok(None);
    };
    let target = match scope.as_str() {
        "agent" => UsageAlertTarget::Agent {
            session_id,
            agent_id,
        },
        "account" => UsageAlertTarget::Account {
            provider,
            profile_id,
        },
        _ => return Ok(None),
    };
    Ok(Some(StoredUsageAlertRule {
        rule_id,
        owner_user_id,
        target,
        unit,
        threshold,
        triggered: triggered != 0,
        updated_at_ms: updated_at_ms.max(0) as u64,
    }))
}

impl DurableKernelStateStore {
    fn run_usage_alert_op(&self, operation: UsageAlertOperation) -> Result<bool, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::UsageAlert(Box::new(
                UsageAlertRequest {
                    operation,
                    response,
                },
            )))?;
        super::await_writer_response(receiver).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.usage_alerts",
            message: error.to_string(),
        })?
    }

    pub(crate) fn set_usage_alert_rule(
        &self,
        owner_user_id: &str,
        target: UsageAlertTarget,
        unit: UsageAlertUnit,
        threshold: f64,
        at_ms: u64,
    ) -> Result<StoredUsageAlertRule, DaemonError> {
        let rule_id = rule_id_for_target(owner_user_id, &target);
        self.run_usage_alert_op(UsageAlertOperation::Set {
            owner_user_id: owner_user_id.to_owned(),
            target: target.clone(),
            unit,
            threshold,
            at_ms,
        })?;
        Ok(StoredUsageAlertRule {
            rule_id,
            owner_user_id: owner_user_id.to_owned(),
            target,
            unit,
            threshold,
            triggered: false,
            updated_at_ms: at_ms,
        })
    }

    pub(crate) fn clear_usage_alert_rule(
        &self,
        owner_user_id: &str,
        target: UsageAlertTarget,
    ) -> Result<bool, DaemonError> {
        self.run_usage_alert_op(UsageAlertOperation::Clear {
            owner_user_id: owner_user_id.to_owned(),
            target,
        })
    }

    pub(crate) fn try_trigger_usage_alert(
        &self,
        rule_id: &str,
        expected_updated_at_ms: u64,
        at_ms: u64,
    ) -> Result<bool, DaemonError> {
        self.run_usage_alert_op(UsageAlertOperation::TryTrigger {
            rule_id: rule_id.to_owned(),
            expected_updated_at_ms,
            at_ms,
        })
    }

    pub(crate) fn reset_usage_alert_triggered(
        &self,
        rule_id: &str,
        at_ms: u64,
    ) -> Result<bool, DaemonError> {
        self.run_usage_alert_op(UsageAlertOperation::ResetTriggered {
            rule_id: rule_id.to_owned(),
            at_ms,
        })
    }

    pub(crate) fn usage_alert_rule_for_target(
        &self,
        owner_user_id: &str,
        target: &UsageAlertTarget,
    ) -> Result<Option<StoredUsageAlertRule>, DaemonError> {
        let rule_id = rule_id_for_target(owner_user_id, target);
        let connection = self.lock_connection("durable_state.usage_alerts.read")?;
        connection
            .query_row(
                "SELECT rule_id, owner_user_id, scope, session_id, agent_id,
                        provider, profile_id, unit, threshold, triggered, updated_at_ms
                 FROM usage_alert_rules WHERE rule_id = ?1",
                params![rule_id],
                row_to_rule,
            )
            .optional()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.usage_alerts.read",
                message: error.to_string(),
            })
            .map(Option::flatten)
    }

    pub(crate) fn agent_usage_alert_rules(&self) -> Result<Vec<StoredUsageAlertRule>, DaemonError> {
        let connection = self.lock_connection("durable_state.usage_alerts.list_agents")?;
        let mut stmt = connection
            .prepare(
                "SELECT rule_id, owner_user_id, scope, session_id, agent_id,
                        provider, profile_id, unit, threshold, triggered, updated_at_ms
                 FROM usage_alert_rules WHERE scope = 'agent'
                 ORDER BY rule_id ASC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.usage_alerts.list_agents",
                message: error.to_string(),
            })?;
        let rows =
            stmt.query_map([], row_to_rule)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.usage_alerts.list_agents",
                    message: error.to_string(),
                })?;
        let mut rules = Vec::new();
        for row in rows {
            if let Some(rule) = row.map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.usage_alerts.list_agents",
                message: error.to_string(),
            })? {
                rules.push(rule);
            }
        }
        Ok(rules)
    }
}
