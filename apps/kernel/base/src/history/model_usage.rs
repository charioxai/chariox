use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::OnceLock;

use crate::account_profile::ProviderAccountUsageSnapshot;
use crate::error::DaemonError;
use crate::local::AgentModelUsage;
use crate::provider::{ModelTokenCounts, ModelTurnUsage};

use super::usage_rates::{AccountMeterSample, UsageTurnRecord};
use super::{operational_history_error, OperationalHistoryStore};

const ACCOUNT_USAGE_SAMPLE_RETENTION_MS: u64 = 14 * 24 * 60 * 60 * 1_000;
const MAX_PENDING_MODEL_USAGE_WRITES: usize = 512;

/// Human-readable agent/Room identity saved alongside model usage rows so
/// deleted agents and assistants still render cleanly in Usage (row 2949).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentUsageAttribution {
    pub agent_label: Option<String>,
    pub session_alias: Option<String>,
    pub is_assistant: bool,
}

#[derive(Debug, Clone)]
pub struct PendingModelUsageWrite {
    pub session_id: String,
    pub agent_id: String,
    pub prompt_id: String,
    pub run_id: String,
    pub provider: String,
    pub account_provider: String,
    pub claude_session_id: Option<String>,
    pub account_profile: Option<String>,
    pub owner_user_id: String,
    pub recorded_at_ms: u64,
    pub usage: Vec<ModelTurnUsage>,
    pub attribution: AgentUsageAttribution,
}

fn merge_model_usage(existing: &mut Vec<ModelTurnUsage>, incoming: &[ModelTurnUsage]) {
    for report in incoming {
        if let Some(current) = existing.iter_mut().find(|item| item.model == report.model) {
            current.tokens.input_tokens =
                current.tokens.input_tokens.max(report.tokens.input_tokens);
            current.tokens.output_tokens = current
                .tokens
                .output_tokens
                .max(report.tokens.output_tokens);
            current.tokens.cached_input_tokens = current
                .tokens
                .cached_input_tokens
                .max(report.tokens.cached_input_tokens);
            current.tokens.cache_write_input_tokens = current
                .tokens
                .cache_write_input_tokens
                .max(report.tokens.cache_write_input_tokens);
        } else {
            existing.push(report.clone());
        }
    }
}

pub fn migrate(connection: &Connection) -> Result<(), DaemonError> {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS history_model_usage (
                session_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                prompt_id TEXT NOT NULL,
                run_id TEXT NOT NULL,
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cached_input_tokens INTEGER NOT NULL,
                cache_write_input_tokens INTEGER NOT NULL,
                account_profile TEXT,
                recorded_at_ms INTEGER NOT NULL DEFAULT 0,
                agent_label TEXT,
                session_alias TEXT,
                is_assistant INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (session_id, agent_id, prompt_id, run_id, model)
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS history_claude_model_totals (
                session_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                provider_session_id TEXT NOT NULL,
                model TEXT NOT NULL,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cached_input_tokens INTEGER NOT NULL,
                cache_write_input_tokens INTEGER NOT NULL,
                PRIMARY KEY (session_id, agent_id, provider_session_id, model)
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS history_account_usage_samples (
                owner_user_id TEXT NOT NULL,
                provider TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                meter_id TEXT NOT NULL,
                observed_at_ms INTEGER NOT NULL,
                resets_at_ms INTEGER,
                window_duration_minutes INTEGER,
                used_percent REAL,
                used_amount REAL,
                unit TEXT,
                PRIMARY KEY (owner_user_id, provider, profile_id, meter_id, observed_at_ms)
            ) WITHOUT ROWID;",
        )
        .map_err(|error| operational_history_error("create model usage table", error))?;

    let mut columns = Vec::new();
    {
        let mut stmt = connection
            .prepare("PRAGMA table_info(history_model_usage)")
            .map_err(|error| operational_history_error("inspect model usage columns", error))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|error| operational_history_error("read model usage columns", error))?;
        for column in rows {
            columns.push(
                column.map_err(|error| {
                    operational_history_error("decode model usage column", error)
                })?,
            );
        }
    }
    if !columns.iter().any(|name| name == "account_profile") {
        connection
            .execute(
                "ALTER TABLE history_model_usage ADD COLUMN account_profile TEXT",
                [],
            )
            .map_err(|error| operational_history_error("add account_profile column", error))?;
    }
    if !columns.iter().any(|name| name == "recorded_at_ms") {
        connection
            .execute(
                "ALTER TABLE history_model_usage ADD COLUMN recorded_at_ms INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .map_err(|error| operational_history_error("add recorded_at_ms column", error))?;
    }
    if !columns.iter().any(|name| name == "agent_label") {
        connection
            .execute(
                "ALTER TABLE history_model_usage ADD COLUMN agent_label TEXT",
                [],
            )
            .map_err(|error| operational_history_error("add agent_label column", error))?;
    }
    if !columns.iter().any(|name| name == "session_alias") {
        connection
            .execute(
                "ALTER TABLE history_model_usage ADD COLUMN session_alias TEXT",
                [],
            )
            .map_err(|error| operational_history_error("add session_alias column", error))?;
    }
    if !columns.iter().any(|name| name == "is_assistant") {
        connection
            .execute(
                "ALTER TABLE history_model_usage ADD COLUMN is_assistant INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .map_err(|error| operational_history_error("add is_assistant column", error))?;
    }
    connection
        .execute(
            "CREATE INDEX IF NOT EXISTS idx_history_model_usage_account_time
             ON history_model_usage (provider, account_profile, recorded_at_ms)",
            [],
        )
        .map_err(|error| operational_history_error("index model usage by account", error))?;
    let mut sample_columns = Vec::new();
    {
        let mut stmt = connection
            .prepare("PRAGMA table_info(history_account_usage_samples)")
            .map_err(|error| {
                operational_history_error("inspect account usage sample columns", error)
            })?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|error| {
                operational_history_error("read account usage sample columns", error)
            })?;
        for column in rows {
            sample_columns.push(column.map_err(|error| {
                operational_history_error("decode account usage sample column", error)
            })?);
        }
    }
    if !sample_columns.iter().any(|name| name == "owner_user_id")
        || !sample_columns.iter().any(|name| name == "provider")
    {
        connection
            .execute_batch(
                "DROP TABLE history_account_usage_samples;
                 CREATE TABLE history_account_usage_samples (
                     owner_user_id TEXT NOT NULL,
                     provider TEXT NOT NULL,
                     profile_id TEXT NOT NULL,
                     meter_id TEXT NOT NULL,
                     observed_at_ms INTEGER NOT NULL,
                     resets_at_ms INTEGER,
                     window_duration_minutes INTEGER,
                     used_percent REAL,
                     used_amount REAL,
                     unit TEXT,
                     PRIMARY KEY (owner_user_id, provider, profile_id, meter_id, observed_at_ms)
                 ) WITHOUT ROWID;",
            )
            .map_err(|error| {
                operational_history_error("recreate account usage samples table", error)
            })?;
    }
    Ok(())
}

fn read_tokens(row: &Row<'_>, first_column: usize) -> rusqlite::Result<ModelTokenCounts> {
    let count = |index| {
        let value: i64 = row.get(index)?;
        u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
    };
    Ok(ModelTokenCounts {
        input_tokens: count(first_column)?,
        output_tokens: count(first_column + 1)?,
        cached_input_tokens: count(first_column + 2)?,
        cache_write_input_tokens: count(first_column + 3)?,
    })
}

/// A result's scope before it is attributed to a prompt.
enum ModelUsageReport<'a> {
    Prompt {
        provider: &'a str,
        usage: &'a [ModelTurnUsage],
    },
    ClaudeSession {
        id: &'a str,
        totals: &'a [ModelTurnUsage],
    },
}

fn token_count_for_storage(value: u64) -> Result<i64, rusqlite::Error> {
    i64::try_from(value).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn claude_prompt_delta(
    transaction: &Transaction<'_>,
    room_and_agent: (&str, &str),
    provider_session_id: &str,
    model: &str,
    total: ModelTokenCounts,
) -> rusqlite::Result<ModelTokenCounts> {
    let (room, agent) = room_and_agent;
    let previous = transaction
        .query_row(
            "SELECT input_tokens, output_tokens, cached_input_tokens, cache_write_input_tokens
             FROM history_claude_model_totals
             WHERE session_id = ?1 AND agent_id = ?2 AND provider_session_id = ?3 AND model = ?4",
            params![room, agent, provider_session_id, model],
            |row| read_tokens(row, 0),
        )
        .optional()?;
    transaction.execute(
        "INSERT INTO history_claude_model_totals VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT (session_id, agent_id, provider_session_id, model) DO UPDATE SET
             input_tokens = excluded.input_tokens, output_tokens = excluded.output_tokens,
             cached_input_tokens = excluded.cached_input_tokens,
             cache_write_input_tokens = excluded.cache_write_input_tokens",
        params![
            room,
            agent,
            provider_session_id,
            model,
            token_count_for_storage(total.input_tokens)?,
            token_count_for_storage(total.output_tokens)?,
            token_count_for_storage(total.cached_input_tokens)?,
            token_count_for_storage(total.cache_write_input_tokens)?,
        ],
    )?;
    // Claude can reset a model's counters within the same native session.
    Ok(previous
        .and_then(|earlier| total.checked_delta_from(earlier))
        .unwrap_or(total))
}

impl OperationalHistoryStore {
    #[cfg(any(test, feature = "test-support"))]
    pub fn save_model_usage(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
        provider: &str,
        usage: &[ModelTurnUsage],
    ) -> Result<(), DaemonError> {
        self.save_model_usage_with_account(
            session_id,
            agent_id,
            prompt_id,
            run_id,
            provider,
            None,
            crate::session::unix_epoch_ms(),
            usage,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_model_usage_with_account(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
        provider: &str,
        account_profile: Option<&str>,
        recorded_at_ms: u64,
        usage: &[ModelTurnUsage],
    ) -> Result<(), DaemonError> {
        self.save_model_usage_with_attribution(
            session_id,
            agent_id,
            prompt_id,
            run_id,
            provider,
            account_profile,
            recorded_at_ms,
            usage,
            &AgentUsageAttribution::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_model_usage_with_attribution(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
        provider: &str,
        account_profile: Option<&str>,
        recorded_at_ms: u64,
        usage: &[ModelTurnUsage],
        attribution: &AgentUsageAttribution,
    ) -> Result<(), DaemonError> {
        self.save_model_usage_report(
            session_id,
            agent_id,
            prompt_id,
            run_id,
            account_profile,
            recorded_at_ms,
            attribution,
            ModelUsageReport::Prompt { provider, usage },
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn save_claude_model_usage(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
        provider_session_id: &str,
        totals: &[ModelTurnUsage],
    ) -> Result<(), DaemonError> {
        self.save_claude_model_usage_with_account(
            session_id,
            agent_id,
            prompt_id,
            run_id,
            provider_session_id,
            None,
            crate::session::unix_epoch_ms(),
            totals,
        )
    }

    pub fn has_pending_claude_model_usage(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_session_id: &str,
    ) -> bool {
        let queue = self
            .pending_model_usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.iter().any(|entry| {
            entry.session_id == session_id
                && entry.agent_id == agent_id
                && entry.claude_session_id.as_deref() == Some(provider_session_id)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn save_claude_model_usage_inner(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
        provider_session_id: &str,
        account_profile: Option<&str>,
        recorded_at_ms: u64,
        totals: &[ModelTurnUsage],
        attribution: &AgentUsageAttribution,
    ) -> Result<(), DaemonError> {
        self.save_model_usage_report(
            session_id,
            agent_id,
            prompt_id,
            run_id,
            account_profile,
            recorded_at_ms,
            attribution,
            ModelUsageReport::ClaudeSession {
                id: provider_session_id,
                totals,
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_claude_model_usage_with_account(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
        provider_session_id: &str,
        account_profile: Option<&str>,
        recorded_at_ms: u64,
        totals: &[ModelTurnUsage],
    ) -> Result<(), DaemonError> {
        self.save_claude_model_usage_with_attribution(
            session_id,
            agent_id,
            prompt_id,
            run_id,
            provider_session_id,
            account_profile,
            recorded_at_ms,
            totals,
            &AgentUsageAttribution::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_claude_model_usage_with_attribution(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
        provider_session_id: &str,
        account_profile: Option<&str>,
        recorded_at_ms: u64,
        totals: &[ModelTurnUsage],
        attribution: &AgentUsageAttribution,
    ) -> Result<(), DaemonError> {
        // Never advance a Claude session's cumulative baseline ahead of an older queued report.
        if self.has_pending_claude_model_usage(session_id, agent_id, provider_session_id) {
            return Err(DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "record Claude model usage",
                message: "older Claude model usage report for this session is still pending retry"
                    .to_string(),
            });
        }
        self.save_claude_model_usage_inner(
            session_id,
            agent_id,
            prompt_id,
            run_id,
            provider_session_id,
            account_profile,
            recorded_at_ms,
            totals,
            attribution,
        )
    }

    pub fn queue_failed_model_usage(&self, entry: PendingModelUsageWrite) {
        if entry.usage.is_empty() {
            return;
        }
        let mut queue = self
            .pending_model_usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = queue.iter_mut().find(|queued| {
            queued.session_id == entry.session_id
                && queued.agent_id == entry.agent_id
                && queued.prompt_id == entry.prompt_id
                && queued.run_id == entry.run_id
                && queued.claude_session_id == entry.claude_session_id
        }) {
            merge_model_usage(&mut existing.usage, &entry.usage);
            if existing.account_profile.is_none() {
                existing.account_profile = entry.account_profile;
            }
            if existing.recorded_at_ms == 0 {
                existing.recorded_at_ms = entry.recorded_at_ms;
            }
            return;
        }
        if queue.len() >= MAX_PENDING_MODEL_USAGE_WRITES {
            if let Some(dropped) = queue.pop_front() {
                tracing::warn!(
                    session_id = %dropped.session_id,
                    agent_id = %dropped.agent_id,
                    prompt_id = %dropped.prompt_id,
                    "dropped oldest pending model usage write after retry queue reached capacity"
                );
            }
        }
        queue.push_back(entry);
    }

    fn persist_pending_model_usage_queue(&self) -> Vec<PendingModelUsageWrite> {
        let mut pending = {
            let mut queue = self
                .pending_model_usage
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if queue.is_empty() {
                return Vec::new();
            }
            std::mem::take(&mut *queue)
        };
        let mut flushed = Vec::new();
        while let Some(entry) = pending.pop_front() {
            let outcome = if let Some(claude_session_id) = entry.claude_session_id.as_deref() {
                self.save_claude_model_usage_inner(
                    &entry.session_id,
                    &entry.agent_id,
                    &entry.prompt_id,
                    &entry.run_id,
                    claude_session_id,
                    entry.account_profile.as_deref(),
                    entry.recorded_at_ms,
                    &entry.usage,
                    &entry.attribution,
                )
            } else {
                self.save_model_usage_with_attribution(
                    &entry.session_id,
                    &entry.agent_id,
                    &entry.prompt_id,
                    &entry.run_id,
                    &entry.provider,
                    entry.account_profile.as_deref(),
                    entry.recorded_at_ms,
                    &entry.usage,
                    &entry.attribution,
                )
            };
            match outcome {
                Ok(()) => flushed.push(entry),
                Err(error) => {
                    tracing::warn!(
                        session_id = %entry.session_id,
                        agent_id = %entry.agent_id,
                        prompt_id = %entry.prompt_id,
                        %error,
                        "retry of pending model usage write failed; keeping queued"
                    );
                    let mut queue = self
                        .pending_model_usage
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut restored = VecDeque::with_capacity(1 + pending.len() + queue.len());
                    restored.push_back(entry);
                    restored.extend(pending);
                    for newer in queue.drain(..) {
                        if let Some(existing) = restored.iter_mut().find(|queued| {
                            queued.session_id == newer.session_id
                                && queued.agent_id == newer.agent_id
                                && queued.prompt_id == newer.prompt_id
                                && queued.run_id == newer.run_id
                                && queued.claude_session_id == newer.claude_session_id
                        }) {
                            merge_model_usage(&mut existing.usage, &newer.usage);
                        } else {
                            restored.push_back(newer);
                        }
                    }
                    while restored.len() > MAX_PENDING_MODEL_USAGE_WRITES {
                        restored.pop_front();
                    }
                    *queue = restored;
                    break;
                }
            }
        }
        flushed
    }

    /// Retry failed model usage writes and return every entry persisted since the last alert pass.
    pub fn flush_pending_model_usage(&self) -> Vec<PendingModelUsageWrite> {
        let mut flushed = {
            let mut alerts = self
                .flushed_model_usage_alerts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            alerts.drain(..).collect::<Vec<_>>()
        };
        flushed.extend(self.persist_pending_model_usage_queue());
        flushed
    }

    fn flush_pending_model_usage_for_reads(&self) {
        let flushed = self.persist_pending_model_usage_queue();
        if flushed.is_empty() {
            return;
        }
        let mut alerts = self
            .flushed_model_usage_alerts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in flushed {
            if alerts.len() >= MAX_PENDING_MODEL_USAGE_WRITES {
                alerts.pop_front();
            }
            alerts.push_back(entry);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_model_usage_writes(&self, count: u64) {
        self.fail_next_model_usage_writes
            .store(count, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_model_usage_count(&self) -> usize {
        self.pending_model_usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    #[allow(clippy::too_many_arguments)]
    fn save_model_usage_report(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
        account_profile: Option<&str>,
        recorded_at_ms: u64,
        attribution: &AgentUsageAttribution,
        report: ModelUsageReport<'_>,
    ) -> Result<(), DaemonError> {
        let (provider, usage, native_session) = match report {
            ModelUsageReport::Prompt { provider, usage } => (provider, usage, None),
            ModelUsageReport::ClaudeSession { id, totals } => ("claude", totals, Some(id)),
        };
        if usage.is_empty() {
            return Ok(());
        }
        #[cfg(any(test, feature = "test-support"))]
        if self
            .fail_next_model_usage_writes
            .try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |remaining| remaining.checked_sub(1),
            )
            .is_ok()
        {
            return Err(DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "record model usage",
                message: "injected model usage write failure".to_string(),
            });
        }
        let mut connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "lock model usage store",
                    message: error.to_string(),
                })?;
        // Reserve the writer before reading the cumulative usage receipt and baseline.
        // A deferred read cannot upgrade after another WAL writer commits.
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| operational_history_error("begin model usage write", error))?;
        let count = |value| {
            token_count_for_storage(value)
                .map_err(|error| operational_history_error("record model usage counters", error))
        };
        for ModelTurnUsage { model, tokens } in usage {
            let tokens = if let Some(native_session) = native_session {
                // The prompt row (including a zero delta) is the receipt. A replay
                // must leave the baseline intact even after newer prompts finish.
                let recorded: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM history_model_usage
                     WHERE session_id = ?1 AND agent_id = ?2 AND prompt_id = ?3 AND run_id = ?4 AND model = ?5)",
                    params![session_id, agent_id, prompt_id, run_id, model],
                    |row| row.get(0),
                ).map_err(|error| operational_history_error("read Claude usage receipt", error))?;
                if recorded {
                    continue;
                }
                claude_prompt_delta(
                    &transaction,
                    (session_id, agent_id),
                    native_session,
                    model,
                    *tokens,
                )
                .map_err(|error| operational_history_error("record Claude session totals", error))?
            } else {
                *tokens
            };
            // Poll retries and leased replays may resend an earlier observation.
            transaction
                .execute(
                    "INSERT INTO history_model_usage (
                         session_id, agent_id, prompt_id, run_id, provider, model,
                         input_tokens, output_tokens, cached_input_tokens, cache_write_input_tokens,
                         account_profile, recorded_at_ms, agent_label, session_alias, is_assistant
                     ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
                     ON CONFLICT (session_id, agent_id, prompt_id, run_id, model) DO UPDATE SET
                         input_tokens = excluded.input_tokens,
                         output_tokens = excluded.output_tokens,
                         cached_input_tokens = excluded.cached_input_tokens,
                         cache_write_input_tokens = excluded.cache_write_input_tokens,
                         account_profile = COALESCE(excluded.account_profile, account_profile),
                         recorded_at_ms = CASE WHEN recorded_at_ms = 0 THEN excluded.recorded_at_ms ELSE recorded_at_ms END,
                         agent_label = COALESCE(excluded.agent_label, agent_label),
                         session_alias = COALESCE(excluded.session_alias, session_alias),
                         is_assistant = MAX(is_assistant, excluded.is_assistant)
                     WHERE excluded.input_tokens >= input_tokens
                       AND excluded.output_tokens >= output_tokens
                       AND excluded.cached_input_tokens >= cached_input_tokens
                       AND excluded.cache_write_input_tokens >= cache_write_input_tokens
                       AND (excluded.input_tokens > input_tokens
                         OR excluded.output_tokens > output_tokens
                         OR excluded.cached_input_tokens > cached_input_tokens
                         OR excluded.cache_write_input_tokens > cache_write_input_tokens)",
                    params![
                        session_id,
                        agent_id,
                        prompt_id,
                        run_id,
                        provider,
                        model,
                        count(tokens.input_tokens)?,
                        count(tokens.output_tokens)?,
                        count(tokens.cached_input_tokens)?,
                        count(tokens.cache_write_input_tokens)?,
                        account_profile,
                        count(recorded_at_ms)?,
                        attribution.agent_label.as_deref(),
                        attribution.session_alias.as_deref(),
                        i64::from(attribution.is_assistant),
                    ],
                )
                .map_err(|error| operational_history_error("record model usage", error))?;
        }
        transaction
            .commit()
            .map_err(|error| operational_history_error("commit model usage", error))
    }

    pub fn turn_model_usage(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        run_id: &str,
    ) -> Result<Vec<ModelTurnUsage>, DaemonError> {
        self.flush_pending_model_usage_for_reads();
        let connection = self.lock_read_connection(Some(session_id))?;
        let result = (|| {
            let mut query = connection.prepare_cached(
                "SELECT model, input_tokens, output_tokens, cached_input_tokens, cache_write_input_tokens
                 FROM history_model_usage
                 WHERE session_id = ?1 AND agent_id = ?2 AND prompt_id = ?3 AND run_id = ?4
                 ORDER BY model",
            )?;
            let rows =
                query.query_map(params![session_id, agent_id, prompt_id, run_id], |row| {
                    Ok(ModelTurnUsage {
                        model: row.get(0)?,
                        tokens: read_tokens(row, 1)?,
                    })
                })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })();
        result.map_err(|error| operational_history_error("read prompt model usage", error))
    }

    pub fn agent_model_usage(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Vec<AgentModelUsage>, DaemonError> {
        self.flush_pending_model_usage_for_reads();
        let connection = self.lock_read_connection(Some(session_id))?;
        let result = (|| {
            let mut query = connection.prepare_cached(
                "SELECT provider, model, SUM(input_tokens), SUM(output_tokens),
                        SUM(cached_input_tokens), SUM(cache_write_input_tokens)
                 FROM history_model_usage WHERE session_id = ?1 AND agent_id = ?2
                 GROUP BY provider, model ORDER BY provider, model",
            )?;
            let rows = query.query_map(params![session_id, agent_id], |row| {
                let provider: String = row.get(0)?;
                let model: String = row.get(1)?;
                let tokens = read_tokens(row, 2)?;
                Ok(AgentModelUsage {
                    api_equivalent_nanodollars: model_cost(&provider, &model, tokens)
                        .map(|amount| amount.to_string()),
                    provider,
                    model,
                    input_tokens: tokens.input_tokens,
                    output_tokens: tokens.output_tokens,
                    cached_input_tokens: tokens.cached_input_tokens,
                    cache_write_input_tokens: tokens.cache_write_input_tokens,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })();
        result.map_err(|error| operational_history_error("read agent model usage", error))
    }

    pub fn record_account_usage_snapshot(
        &self,
        owner_user_id: &str,
        snapshot: &ProviderAccountUsageSnapshot,
    ) -> Result<(), DaemonError> {
        if snapshot.meters.is_empty() {
            return Ok(());
        }
        let mut connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "lock account usage samples",
                    message: error.to_string(),
                })?;
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| {
                operational_history_error("begin account usage sample write", error)
            })?;
        let cutoff =
            crate::session::unix_epoch_ms().saturating_sub(ACCOUNT_USAGE_SAMPLE_RETENTION_MS);
        for meter in &snapshot.meters {
            let observed = token_count_for_storage(meter.observed_at_ms)
                .map_err(|error| operational_history_error("encode meter timestamp", error))?;
            let resets = meter
                .resets_at_ms
                .map(token_count_for_storage)
                .transpose()
                .map_err(|error| {
                    operational_history_error("encode meter reset timestamp", error)
                })?;
            let window = meter
                .window_duration_minutes
                .map(token_count_for_storage)
                .transpose()
                .map_err(|error| operational_history_error("encode meter window", error))?;
            transaction
                .execute(
                    "INSERT INTO history_account_usage_samples (
                         owner_user_id, provider, profile_id, meter_id, observed_at_ms,
                         resets_at_ms, window_duration_minutes, used_percent, used_amount, unit
                     ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                     ON CONFLICT (owner_user_id, provider, profile_id, meter_id, observed_at_ms)
                     DO UPDATE SET
                         resets_at_ms = excluded.resets_at_ms,
                         window_duration_minutes = excluded.window_duration_minutes,
                         used_percent = excluded.used_percent,
                         used_amount = excluded.used_amount,
                         unit = excluded.unit",
                    params![
                        owner_user_id,
                        snapshot.provider,
                        snapshot.profile_id,
                        meter.meter_id,
                        observed,
                        resets,
                        window,
                        meter.used_percent,
                        meter.used,
                        meter.unit,
                    ],
                )
                .map_err(|error| operational_history_error("record account usage sample", error))?;
        }
        let cutoff_i64 = token_count_for_storage(cutoff)
            .map_err(|error| operational_history_error("encode sample cutoff", error))?;
        transaction
            .execute(
                "DELETE FROM history_account_usage_samples WHERE observed_at_ms < ?1",
                params![cutoff_i64],
            )
            .map_err(|error| operational_history_error("prune account usage samples", error))?;
        transaction
            .commit()
            .map_err(|error| operational_history_error("commit account usage samples", error))
    }

    pub fn agent_usage_turn_records(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Vec<UsageTurnRecord>, DaemonError> {
        self.flush_pending_model_usage_for_reads();
        let connection = self.lock_read_connection(Some(session_id))?;
        let result = (|| {
            let mut query = connection.prepare_cached(
                "SELECT session_id, agent_id, provider, model, account_profile, recorded_at_ms,
                        input_tokens, output_tokens, cached_input_tokens, cache_write_input_tokens,
                        agent_label, session_alias, is_assistant
                 FROM history_model_usage
                 WHERE session_id = ?1 AND agent_id = ?2
                 ORDER BY recorded_at_ms, prompt_id, run_id, model",
            )?;
            let rows = query.query_map(params![session_id, agent_id], read_turn_record)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })();
        result.map_err(|error| operational_history_error("read agent usage turns", error))
    }

    pub fn account_usage_turn_records(
        &self,
        provider: &str,
        account_profile: &str,
        since_ms: Option<u64>,
    ) -> Result<Vec<UsageTurnRecord>, DaemonError> {
        self.flush_pending_model_usage_for_reads();
        let connection = self.lock_read_connection(None)?;
        let since_i64 = since_ms
            .map(token_count_for_storage)
            .transpose()
            .map_err(|error| {
                operational_history_error("encode account usage window start", error)
            })?;
        let result = (|| {
            if let Some(since) = since_i64 {
                let mut query = connection.prepare_cached(
                    "SELECT session_id, agent_id, provider, model, account_profile, recorded_at_ms,
                            input_tokens, output_tokens, cached_input_tokens, cache_write_input_tokens,
                            agent_label, session_alias, is_assistant
                     FROM history_model_usage
                     WHERE provider = ?1 AND account_profile = ?2 AND recorded_at_ms >= ?3
                     ORDER BY recorded_at_ms, session_id, agent_id, prompt_id, run_id, model",
                )?;
                let rows =
                    query.query_map(params![provider, account_profile, since], read_turn_record)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            } else {
                let mut query = connection.prepare_cached(
                    "SELECT session_id, agent_id, provider, model, account_profile, recorded_at_ms,
                            input_tokens, output_tokens, cached_input_tokens, cache_write_input_tokens,
                            agent_label, session_alias, is_assistant
                     FROM history_model_usage
                     WHERE provider = ?1 AND account_profile = ?2
                     ORDER BY recorded_at_ms, session_id, agent_id, prompt_id, run_id, model",
                )?;
                let rows = query.query_map(params![provider, account_profile], read_turn_record)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            }
        })();
        result.map_err(|error| operational_history_error("read account usage turns", error))
    }

    pub fn account_usage_samples(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<Vec<AccountMeterSample>, DaemonError> {
        let connection = self.lock_read_connection(None)?;
        let result = (|| {
            let mut query = connection.prepare_cached(
                "SELECT meter_id, observed_at_ms, resets_at_ms, window_duration_minutes,
                        used_percent, used_amount, unit
                 FROM history_account_usage_samples
                 WHERE owner_user_id = ?1 AND provider = ?2 AND profile_id = ?3
                 ORDER BY observed_at_ms",
            )?;
            let rows = query.query_map(params![owner_user_id, provider, profile_id], |row| {
                let u64_col = |idx: usize| -> rusqlite::Result<u64> {
                    let v: i64 = row.get(idx)?;
                    u64::try_from(v).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(idx, v))
                };
                let opt_u64 = |idx: usize| -> rusqlite::Result<Option<u64>> {
                    row.get::<_, Option<i64>>(idx)?
                        .map(|v| {
                            u64::try_from(v)
                                .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(idx, v))
                        })
                        .transpose()
                };
                Ok(AccountMeterSample {
                    meter_id: row.get(0)?,
                    observed_at_ms: u64_col(1)?,
                    resets_at_ms: opt_u64(2)?,
                    window_duration_minutes: opt_u64(3)?,
                    used_percent: row.get(4)?,
                    used_amount: row.get(5)?,
                    unit: row.get(6)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })();
        result.map_err(|error| operational_history_error("read account usage samples", error))
    }
}

fn read_turn_record(row: &Row<'_>) -> rusqlite::Result<UsageTurnRecord> {
    let provider: String = row.get(2)?;
    let model: String = row.get(3)?;
    let recorded_raw: i64 = row.get(5)?;
    let recorded_at_ms = u64::try_from(recorded_raw)
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(5, recorded_raw))?;
    let tokens = read_tokens(row, 6)?;
    let cost_nanodollars = model_cost(&provider, &model, tokens);
    let agent_label: Option<String> = row.get(10)?;
    let session_alias: Option<String> = row.get(11)?;
    let is_assistant: i64 = row.get(12)?;
    Ok(UsageTurnRecord {
        session_id: row.get(0)?,
        agent_id: row.get(1)?,
        provider,
        model,
        account_profile: row.get(4)?,
        recorded_at_ms,
        tokens,
        cost_nanodollars,
        agent_label,
        session_alias,
        is_assistant: is_assistant != 0,
    })
}

#[derive(Deserialize)]
struct ApiEquivalentTokenRate {
    provider: String,
    model: String,
    input: u64,
    output: u64,
    cached_input: u64,
    cache_write: Option<u64>,
}

fn model_cost(provider: &str, model: &str, tokens: ModelTokenCounts) -> Option<u128> {
    static TOKEN_RATES: OnceLock<Vec<ApiEquivalentTokenRate>> = OnceLock::new();
    let rates = TOKEN_RATES.get_or_init(|| {
        serde_json::from_str(include_str!("api_equivalent_token_rates.json"))
            .expect("API-equivalent token rate table must be valid")
    });
    let rate = rates
        .iter()
        .find(|rate| rate.provider == provider && rate.model == model)?;
    let uncached = tokens
        .input_tokens
        .checked_sub(tokens.cached_input_tokens)?
        .checked_sub(tokens.cache_write_input_tokens)?;
    let write_cost = if tokens.cache_write_input_tokens == 0 {
        0
    } else {
        u128::from(tokens.cache_write_input_tokens) * u128::from(rate.cache_write?)
    };
    Some(
        u128::from(uncached) * u128::from(rate.input)
            + u128::from(tokens.output_tokens) * u128::from(rate.output)
            + u128::from(tokens.cached_input_tokens) * u128::from(rate.cached_input)
            + write_cost,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn claude_model_usage_waits_for_a_concurrent_history_writer() {
        let scratch = crate::test_support::TestTempDir::new("claude-model-usage-writer");
        let path = scratch.join("history.sqlite");
        let store = OperationalHistoryStore::open(path.clone()).unwrap();
        let mut writer = Connection::open(path).unwrap();
        let transaction = writer
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        transaction
            .execute(
                "INSERT INTO history_claude_model_totals VALUES (?1,?2,?3,?4,20,2,0,0)",
                params!["room", "agent", "native-session", "model"],
            )
            .unwrap();

        let usage = [ModelTurnUsage {
            model: "model".into(),
            tokens: ModelTokenCounts {
                input_tokens: 30,
                output_tokens: 3,
                cached_input_tokens: 0,
                cache_write_input_tokens: 0,
            },
        }];
        std::thread::scope(|scope| {
            let (ready, started) = mpsc::channel();
            let (result, saved) = mpsc::channel();
            let store = &store;
            let usage = &usage;
            scope.spawn(move || {
                ready.send(()).unwrap();
                result
                    .send(store.save_claude_model_usage(
                        "room",
                        "agent",
                        "prompt",
                        "run",
                        "native-session",
                        usage,
                    ))
                    .unwrap();
            });
            started.recv().unwrap();
            // The deferred upgrade fails immediately while the holder is active. An
            // immediate transaction waits for the writer, then reads its new total.
            let finished = saved.recv_timeout(Duration::from_millis(500));
            transaction.commit().unwrap();
            match finished {
                Ok(outcome) => outcome,
                Err(mpsc::RecvTimeoutError::Timeout) => saved.recv().unwrap(),
                Err(error) => panic!("usage writer stopped: {error}"),
            }
            .unwrap();
        });
        let usage = store
            .turn_model_usage("room", "agent", "prompt", "run")
            .unwrap();
        assert_eq!(usage[0].tokens.input_tokens, 10);
        assert_eq!(usage[0].tokens.output_tokens, 1);
    }

    #[test]
    fn row_1513_failed_model_usage_write_is_queued_coalesced_and_persisted_on_retry() {
        let scratch = crate::test_support::TestTempDir::new("row1513-model-usage-retry");
        let store = OperationalHistoryStore::open(scratch.join("history.sqlite")).unwrap();
        let make = |input, output| PendingModelUsageWrite {
            session_id: "room".into(),
            agent_id: "agent".into(),
            prompt_id: "prompt-1".into(),
            run_id: "run-1".into(),
            provider: "codex".into(),
            account_provider: "codex".into(),
            claude_session_id: None,
            account_profile: Some("default".into()),
            owner_user_id: "owner".into(),
            recorded_at_ms: 1_700_000_000_000,
            usage: vec![ModelTurnUsage {
                model: "gpt-5.4".into(),
                tokens: ModelTokenCounts {
                    input_tokens: input,
                    output_tokens: output,
                    cached_input_tokens: 0,
                    cache_write_input_tokens: 0,
                },
            }],
            attribution: AgentUsageAttribution::default(),
        };

        store.fail_next_model_usage_writes(2);
        assert!(store
            .save_model_usage_with_account(
                "room",
                "agent",
                "prompt-1",
                "run-1",
                "codex",
                Some("default"),
                1_700_000_000_000,
                &make(400, 40).usage,
            )
            .is_err());
        store.queue_failed_model_usage(make(400, 40));
        store.queue_failed_model_usage(make(650, 75));
        assert_eq!(store.pending_model_usage_count(), 1);

        // First retry still fails -> entry remains queued.
        assert!(store.flush_pending_model_usage().is_empty());
        assert_eq!(store.pending_model_usage_count(), 1);

        // Second retry succeeds -> coalesced higher counters are persisted and returned for alerts.
        let flushed = store.flush_pending_model_usage();
        assert_eq!(flushed.len(), 1);
        assert_eq!(store.pending_model_usage_count(), 0);
        let stored = store
            .turn_model_usage("room", "agent", "prompt-1", "run-1")
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].tokens.input_tokens, 650);
        assert_eq!(stored[0].tokens.output_tokens, 75);
    }

    #[test]
    fn row_1513_pending_model_usage_flushes_on_read_when_no_more_turns_arrive() {
        let scratch = crate::test_support::TestTempDir::new("row1513-model-usage-read-flush");
        let store = OperationalHistoryStore::open(scratch.join("history.sqlite")).unwrap();
        store.queue_failed_model_usage(PendingModelUsageWrite {
            session_id: "room".into(),
            agent_id: "agent".into(),
            prompt_id: "prompt-1".into(),
            run_id: "run-1".into(),
            provider: "codex".into(),
            account_provider: "codex".into(),
            claude_session_id: None,
            account_profile: Some("default".into()),
            owner_user_id: "owner".into(),
            recorded_at_ms: 1_700_000_000_000,
            usage: vec![ModelTurnUsage {
                model: "gpt-5.4".into(),
                tokens: ModelTokenCounts {
                    input_tokens: 900,
                    output_tokens: 90,
                    cached_input_tokens: 0,
                    cache_write_input_tokens: 0,
                },
            }],
            attribution: AgentUsageAttribution::default(),
        });

        let stored = store.agent_model_usage("room", "agent").unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].input_tokens, 900);
        assert_eq!(stored[0].output_tokens, 90);
        assert_eq!(store.pending_model_usage_count(), 0);
        // Alert metadata is still surfaced to the next runtime flush pass.
        let alerts = store.flush_pending_model_usage();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].prompt_id, "prompt-1");
    }

    #[test]
    fn row_1513_claude_usage_stays_ordered_when_older_retry_still_fails() {
        let scratch = crate::test_support::TestTempDir::new("row1513-claude-usage-order");
        let store = OperationalHistoryStore::open(scratch.join("history.sqlite")).unwrap();
        let make = |prompt_id: &str, total: u64| PendingModelUsageWrite {
            session_id: "room".into(),
            agent_id: "agent".into(),
            prompt_id: prompt_id.into(),
            run_id: "run-1".into(),
            provider: "claude".into(),
            account_provider: "claude".into(),
            claude_session_id: Some("claude-sess-1".into()),
            account_profile: Some("default".into()),
            owner_user_id: "owner".into(),
            recorded_at_ms: 1_700_000_000_000,
            usage: vec![ModelTurnUsage {
                model: "claude-sonnet-4".into(),
                tokens: ModelTokenCounts {
                    input_tokens: total,
                    output_tokens: 0,
                    cached_input_tokens: 0,
                    cache_write_input_tokens: 0,
                },
            }],
            attribution: AgentUsageAttribution::default(),
        };

        // Fail initial write for prompt A (cumulative total 100) and its first retry.
        store.fail_next_model_usage_writes(2);
        let entry_a = make("prompt-a", 100);
        assert!(store
            .save_claude_model_usage_with_account(
                "room",
                "agent",
                "prompt-a",
                "run-1",
                "claude-sess-1",
                Some("default"),
                1_700_000_000_000,
                &entry_a.usage,
            )
            .is_err());
        store.queue_failed_model_usage(entry_a);

        // Next batch arrives for prompt B (cumulative total 150): retry of A still fails.
        assert!(store.flush_pending_model_usage().is_empty());
        assert!(store.has_pending_claude_model_usage("room", "agent", "claude-sess-1"));

        // Direct write of B must be refused while A is still pending, so B queues behind A
        // instead of advancing the cumulative baseline to 150 ahead of A.
        let entry_b = make("prompt-b", 150);
        assert!(store
            .save_claude_model_usage_with_account(
                "room",
                "agent",
                "prompt-b",
                "run-1",
                "claude-sess-1",
                Some("default"),
                1_700_000_000_000,
                &entry_b.usage,
            )
            .is_err());
        store.queue_failed_model_usage(entry_b);
        assert_eq!(store.pending_model_usage_count(), 2);

        // Once writes recover, A (100) flushes before B (delta 50), keeping total at 150 (not 250).
        let flushed = store.flush_pending_model_usage();
        assert_eq!(flushed.len(), 2);
        assert_eq!(flushed[0].prompt_id, "prompt-a");
        assert_eq!(flushed[1].prompt_id, "prompt-b");
        assert_eq!(
            store
                .turn_model_usage("room", "agent", "prompt-a", "run-1")
                .unwrap()[0]
                .tokens
                .input_tokens,
            100
        );
        assert_eq!(
            store
                .turn_model_usage("room", "agent", "prompt-b", "run-1")
                .unwrap()[0]
                .tokens
                .input_tokens,
            50
        );

        // Follow-up prompt C (cumulative total 180) computes delta 30 from baseline 150.
        let entry_c = make("prompt-c", 180);
        store
            .save_claude_model_usage_with_account(
                "room",
                "agent",
                "prompt-c",
                "run-1",
                "claude-sess-1",
                Some("default"),
                1_700_000_000_000,
                &entry_c.usage,
            )
            .unwrap();
        assert_eq!(
            store
                .turn_model_usage("room", "agent", "prompt-c", "run-1")
                .unwrap()[0]
                .tokens
                .input_tokens,
            30
        );
        let agent_totals = store.agent_model_usage("room", "agent").unwrap();
        assert_eq!(agent_totals[0].input_tokens, 180);
    }

    #[test]
    fn row2949_persists_agent_label_and_assistant_flag_for_deleted_usage() {
        let scratch = crate::test_support::TestTempDir::new("row2949-deleted-usage");
        let store = OperationalHistoryStore::open(scratch.join("history.sqlite")).unwrap();
        let usage = [ModelTurnUsage {
            model: "claude-sonnet-4".into(),
            tokens: ModelTokenCounts {
                input_tokens: 500,
                output_tokens: 200,
                cached_input_tokens: 0,
                cache_write_input_tokens: 0,
            },
        }];
        store
            .save_model_usage_with_attribution(
                "room-1",
                "agent-deadbeef",
                "p1",
                "r1",
                "claude",
                Some("claude1"),
                1_700_000_000_000,
                &usage,
                &AgentUsageAttribution {
                    agent_label: Some("Mail Assistant".into()),
                    session_alias: Some("Inbox".into()),
                    is_assistant: true,
                },
            )
            .unwrap();
        let turns = store
            .account_usage_turn_records("claude", "claude1", None)
            .unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].agent_label.as_deref(), Some("Mail Assistant"));
        assert_eq!(turns[0].session_alias.as_deref(), Some("Inbox"));
        assert!(turns[0].is_assistant);
    }
}
