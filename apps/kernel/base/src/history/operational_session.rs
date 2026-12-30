// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;
use std::sync::MutexGuard;
use std::time::Duration;

use rusqlite::{params, OptionalExtension};

use crate::error::DaemonError;
use crate::session::PromptOrigin;

use super::session_log::external_provider_observed_merge_key_with_prefix_is_state_signal;
use super::{
    HistoryEvent, HistoryEventTurnContext, OperationalHistoryStore, SessionHistoryEntry,
    SessionHistoryEntryKind, SessionHistoryEntrySource,
};
use super::{STARTED_PROMPT_MERGE_KEY_PREFIX, STEERING_PROMPT_MERGE_KEY_PREFIX};

/// A prompt the kernel sent, with the local files it attached: the provider may echo it behind an
/// `@path` mention of each of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharioxOwnedPrompt {
    pub text: String,
    pub attachment_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalImportHistoryIndex {
    pub chariox_owned_prompts: Vec<String>,
    pub external_entries_by_merge_key: BTreeMap<String, ExternalImportHistoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalImportHistoryEntry {
    pub kind: SessionHistoryEntryKind,
    pub text: String,
    pub external_provider: Option<String>,
    pub external_provider_session_id: Option<String>,
    pub external_provider_turn_id: Option<String>,
    pub observed_at_ms: Option<u64>,
    pub external_observation: Option<super::SessionHistoryExternalObservation>,
}

/// How a prompt ended, as history stores it.
#[derive(Debug, Clone)]
pub struct PromptEnding {
    pub ended_at_ms: u64,
    pub status: crate::git_observer::CompletedTurnSettlementStatus,
    pub outcome: crate::provider::TurnOutcome,
}

const PROMPT_TURN_BOUNDARIES_SQL: &str =
    "SELECT MIN(CASE WHEN merge_key != ?5 THEN sequence END), MAX(sequence)
     FROM history_events
     WHERE session_id = ?1 AND agent_id = ?2 AND merge_key IN (?3, ?4, ?5)
       AND kind = 'user_prompt'";
const PROMPT_TURN_ROWS_SQL: &str = "SELECT event_json, sequence FROM history_events
     WHERE session_id = ?1 AND agent_id = ?2 AND sequence >= ?3
     ORDER BY sequence";
const MANAGED_OUTPUT_SQL: &str = "SELECT event_json FROM history_events
     WHERE session_id = ?1 AND agent_id = ?2 AND merge_key = ?3
       AND kind = 'provider_output'";

impl OperationalHistoryStore {
    pub fn lock_legacy_import(&self) -> Result<MutexGuard<'_, ()>, DaemonError> {
        self.legacy_import_lock
            .lock()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "lock legacy history import",
                message: error.to_string(),
            })
    }

    pub fn mark_legacy_fallback_disabled(&self, session_id: &str) -> Result<(), DaemonError> {
        let connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "lock legacy history fallback marker",
                    message: error.to_string(),
                })?;
        connection
            .execute(
                "INSERT INTO history_session_markers (
                    session_id,
                    legacy_fallback_disabled_at_ms
                 ) VALUES (?1, ?2)
                 ON CONFLICT(session_id) DO UPDATE SET
                    legacy_fallback_disabled_at_ms = excluded.legacy_fallback_disabled_at_ms",
                params![session_id, super::unix_epoch_ms() as i64],
            )
            .map(|_| ())
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "mark legacy history fallback disabled",
                message: error.to_string(),
            })
    }

    /// Best-effort marker update for read paths (`GetSessionHistoryOutline`,
    /// `load_session_history_entries`): if `operational.db` is currently busy or full,
    /// defer recording the marker instead of failing a read-only history load.
    pub fn mark_legacy_fallback_disabled_if_writable(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        if self.has_pending_events()
            || self.writer_condition()
                != crate::durable_state::storage_full::DurableWriterCondition::Writable
        {
            return Ok(());
        }
        let Ok(connection) = self.connection.try_lock() else {
            return Ok(());
        };
        let _ = connection.busy_timeout(Duration::from_millis(50));
        let result = connection.execute(
            "INSERT INTO history_session_markers (
                session_id,
                legacy_fallback_disabled_at_ms
             ) VALUES (?1, ?2)
             ON CONFLICT(session_id) DO UPDATE SET
                legacy_fallback_disabled_at_ms = excluded.legacy_fallback_disabled_at_ms",
            params![session_id, super::unix_epoch_ms() as i64],
        );
        let _ = connection.busy_timeout(Duration::from_secs(5));
        match result {
            Ok(_) => Ok(()),
            Err(error)
                if matches!(
                    error.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                ) || crate::durable_state::storage_full::is_storage_full(&error) =>
            {
                Ok(())
            }
            Err(error) => Err(DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "mark legacy history fallback disabled",
                message: error.to_string(),
            }),
        }
    }

    pub fn list_session_history_agent_ids(
        &self,
        session_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) {
            return Ok(Vec::new());
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT agent_id
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id IS NOT NULL
                 GROUP BY agent_id
                 ORDER BY MIN(sequence) ASC, agent_id ASC",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare operational history agent list",
                message: error.to_string(),
            })?;
        let mut rows = statement.query(params![session_id]).map_err(|error| {
            DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load operational history agent list",
                message: error.to_string(),
            }
        })?;
        let mut agent_ids = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "read operational history agent list",
                message: error.to_string(),
            })?
        {
            agent_ids.push(row.get::<_, String>(0).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "read operational history agent id",
                    message: error.to_string(),
                }
            })?);
        }
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id) && event.agent_id.is_some()
            });
            for event in pending {
                if let Some(agent_id) = event.agent_id {
                    if !self.is_agent_purging(&agent_id) && !agent_ids.contains(&agent_id) {
                        agent_ids.push(agent_id);
                    }
                }
            }
        }
        Ok(agent_ids)
    }

    /// The newest history sequence stored for an agent: the revision of its transcript.
    pub fn latest_session_agent_sequence(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<u64, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(0);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut latest = connection
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0)
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2",
                params![session_id, agent_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|sequence| sequence.max(0) as u64)
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "read agent history revision",
                message: error.to_string(),
            })?;
        if self.has_pending_events() {
            for event in self.pending_events_matching(|e| {
                e.session_id.as_deref() == Some(session_id)
                    && e.agent_id.as_deref() == Some(agent_id)
            }) {
                latest = latest.max(event.sequence);
            }
        }
        Ok(latest)
    }

    /// The newest prompts of an agent, oldest first. A prompt its worker put back before anything
    /// ran writes its row again when it starts again: only the newest one counts.
    pub fn load_latest_user_prompt_events(
        &self,
        session_id: &str,
        agent_id: &str,
        before_sequence: Option<u64>,
        limit: usize,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.load_latest_user_prompt_events_filtered(
            session_id,
            agent_id,
            before_sequence,
            limit,
            false,
        )
    }

    /// Bounded newest-first read of `user_prompt` events that are NOT observed
    /// from outside Chariox, applying the exclusion inside SQL before `LIMIT`
    /// so external prompts cannot evict retained Chariox-owned prompts.
    pub fn load_latest_chariox_owned_user_prompt_events(
        &self,
        session_id: &str,
        agent_id: &str,
        before_sequence: Option<u64>,
        limit: usize,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.load_latest_user_prompt_events_filtered(
            session_id,
            agent_id,
            before_sequence,
            limit,
            true,
        )
    }

    /// Returns the stored start timestamp (`timestamp_ms`) of the latest `user_prompt` event for
    /// `(session_id, agent_id, prompt_id)`, if recorded in operational history.
    pub fn prompt_turn_started_at_ms(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Option<u64>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(None);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let timestamp: Option<i64> = connection
            .query_row(
                "SELECT MAX(timestamp_ms)
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND prompt_id = ?3
                   AND kind = 'user_prompt'",
                params![session_id, agent_id, prompt_id],
                |row| row.get(0),
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load prompt turn start time",
                message: error.to_string(),
            })?;
        let mut best = timestamp.and_then(|value| u64::try_from(value).ok());
        if self.has_pending_events() {
            for event in self.pending_events_matching(|e| {
                e.session_id.as_deref() == Some(session_id)
                    && e.agent_id.as_deref() == Some(agent_id)
                    && e.prompt_id.as_deref() == Some(prompt_id)
                    && e.kind == super::HistoryEventKind::UserPrompt
            }) {
                best = Some(best.map_or(event.timestamp_ms, |prev| prev.max(event.timestamp_ms)));
            }
        }
        Ok(best)
    }

    fn load_latest_user_prompt_events_filtered(
        &self,
        session_id: &str,
        agent_id: &str,
        before_sequence: Option<u64>,
        limit: usize,
        exclude_external_observed: bool,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT event_json
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND kind = 'user_prompt'
                   AND (?3 IS NULL OR sequence < ?3)
                   AND (metadata_text IS NULL OR metadata_text NOT LIKE ?4)
                   AND (?8 = 0 OR (
                     CASE
                       WHEN json_extract(event_json, '$.metadata.prompt_origin') = 'external' THEN 0
                       WHEN json_extract(event_json, '$.metadata.prompt_origin') IS NOT NULL THEN 1
                       WHEN metadata_text IS NULL THEN 1
                       ELSE instr(char(10) || metadata_text || char(10), char(10) || ?7 || char(10)) = 0
                     END
                   ) = 1)
                   AND NOT (
                     merge_key IS NOT NULL
                     AND substr(merge_key, 1, length(?6)) = ?6
                     AND EXISTS (
                       SELECT 1 FROM history_events AS later
                       WHERE later.session_id = ?1 AND later.agent_id = ?2
                         AND later.merge_key = history_events.merge_key
                         AND later.sequence > history_events.sequence
                         AND later.kind = 'user_prompt'
                     )
                   )
                 ORDER BY sequence DESC
                 LIMIT ?5",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare latest user prompt history load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![
                session_id,
                agent_id,
                before_sequence.map(|sequence| sequence as i64),
                format!("%{STEERING_PROMPT_MERGE_KEY_PREFIX}%"),
                limit.max(1) as i64,
                STARTED_PROMPT_MERGE_KEY_PREFIX,
                SessionHistoryEntrySource::EXTERNAL_PROVIDER_OBSERVED_METADATA_LINE,
                i64::from(exclude_external_observed),
            ])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load latest user prompt history events",
                message: error.to_string(),
            })?;
        let mut events = read_history_events_from_rows(session_id, &mut rows)?;
        events.reverse();
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                if event.session_id.as_deref() != Some(session_id)
                    || event.agent_id.as_deref() != Some(agent_id)
                    || event.kind != super::HistoryEventKind::UserPrompt
                {
                    return false;
                }
                if before_sequence.is_some_and(|before| event.sequence >= before) {
                    return false;
                }
                let metadata_text = super::searchable_metadata(event);
                if metadata_text.contains(STEERING_PROMPT_MERGE_KEY_PREFIX) {
                    return false;
                }
                if exclude_external_observed {
                    let entry = event.to_session_history_entry();
                    if !history_user_prompt_counts_as_chariox_owned(entry.as_ref(), &metadata_text)
                    {
                        return false;
                    }
                }
                true
            });
            if !pending.is_empty() {
                let mut merged = super::pending_spool::merge_events_asc(events, pending);
                let mut latest_start_seq: std::collections::HashMap<String, u64> =
                    std::collections::HashMap::new();
                for event in &merged {
                    if let Some(key) = super::history_event_merge_key(event)
                        .filter(|key| key.starts_with(STARTED_PROMPT_MERGE_KEY_PREFIX))
                    {
                        latest_start_seq
                            .entry(key.to_string())
                            .and_modify(|seq| *seq = (*seq).max(event.sequence))
                            .or_insert(event.sequence);
                    }
                }
                merged.retain(|event| {
                    super::history_event_merge_key(event)
                        .filter(|key| key.starts_with(STARTED_PROMPT_MERGE_KEY_PREFIX))
                        .is_none_or(|key| latest_start_seq.get(key) == Some(&event.sequence))
                });
                let max_items = limit.max(1);
                if merged.len() > max_items {
                    let drop_count = merged.len() - max_items;
                    merged.drain(..drop_count);
                }
                events = merged;
            }
        }
        Ok(events)
    }

    /// Whether `event` is the row of an earlier start of a prompt that started again later
    /// (`load_latest_user_prompt_events`).
    pub fn prompt_started_again_later(
        &self,
        session_id: &str,
        agent_id: &str,
        event: &HistoryEvent,
    ) -> Result<bool, DaemonError> {
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(false);
        }
        let Some(merge_key) = super::history_event_merge_key(event).filter(|key| {
            event.kind == super::HistoryEventKind::UserPrompt
                && key.starts_with(STARTED_PROMPT_MERGE_KEY_PREFIX)
        }) else {
            return Ok(false);
        };
        let in_db = self
            .lock_read_connection(Some(session_id))?
            .query_row(
                "SELECT EXISTS (
                   SELECT 1 FROM history_events
                   WHERE session_id = ?1 AND agent_id = ?2 AND merge_key = ?3
                     AND sequence > ?4 AND kind = 'user_prompt'
                 )",
                params![session_id, agent_id, merge_key, event.sequence as i64],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "read whether a prompt started again",
                message: error.to_string(),
            })?;
        if in_db {
            return Ok(true);
        }
        Ok(self.any_pending_event_matching(|candidate| {
            candidate.session_id.as_deref() == Some(session_id)
                && candidate.agent_id.as_deref() == Some(agent_id)
                && candidate.kind == super::HistoryEventKind::UserPrompt
                && candidate.sequence > event.sequence
                && super::history_event_merge_key(candidate) == Some(merge_key)
        }))
    }

    pub fn load_agent_notice_events_before(
        &self,
        session_id: &str,
        agent_id: &str,
        before_sequence: Option<u64>,
        limit: usize,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        // Secondary outline supplement; primary outline prompt loading already honors the test read delay.
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT event_json
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND kind = 'notice'
                   AND (?3 IS NULL OR sequence < ?3)
                 ORDER BY sequence DESC
                 LIMIT ?4",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare agent notice history load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![
                session_id,
                agent_id,
                before_sequence.map(|sequence| sequence as i64),
                limit.max(1) as i64,
            ])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load agent notice history events",
                message: error.to_string(),
            })?;
        let mut events = read_history_events_from_rows(session_id, &mut rows)?;
        events.reverse();
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.as_deref() == Some(agent_id)
                    && event.kind == super::HistoryEventKind::Notice
                    && before_sequence.is_none_or(|before| event.sequence < before)
            });
            if !pending.is_empty() {
                events = super::pending_spool::merge_events_asc(events, pending);
                let max_items = limit.max(1);
                if events.len() > max_items {
                    let drop_count = events.len() - max_items;
                    events.drain(..drop_count);
                }
            }
        }
        Ok(events)
    }

    pub fn load_room_notice_events(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        if self.is_session_purging(session_id) {
            return Ok(Vec::new());
        }
        // Secondary outline supplement; primary outline prompt loading already honors the test read delay.
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT event_json
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id IS NULL AND kind = 'notice'
                 ORDER BY sequence DESC
                 LIMIT ?2",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare room notice history load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![session_id, limit.max(1) as i64])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load room notice history events",
                message: error.to_string(),
            })?;
        let mut events = read_history_events_from_rows(session_id, &mut rows)?;
        events.reverse();
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.is_none()
                    && event.kind == super::HistoryEventKind::Notice
            });
            if !pending.is_empty() {
                events = super::pending_spool::merge_events_asc(events, pending);
                let max_items = limit.max(1);
                if events.len() > max_items {
                    let drop_count = events.len() - max_items;
                    events.drain(..drop_count);
                }
            }
        }
        Ok(events)
    }

    pub fn load_latest_provider_output_event(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(None);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT event_json
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND kind = 'provider_output'
                 ORDER BY sequence DESC
                 LIMIT 1",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare latest provider output history load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![session_id, agent_id])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load latest provider output history event",
                message: error.to_string(),
            })?;
        let mut latest = read_history_events_from_rows(session_id, &mut rows)?
            .into_iter()
            .next();
        if self.has_pending_events() {
            for event in self.pending_events_matching(|e| {
                e.session_id.as_deref() == Some(session_id)
                    && e.agent_id.as_deref() == Some(agent_id)
                    && e.kind == super::HistoryEventKind::ProviderOutput
            }) {
                if latest
                    .as_ref()
                    .is_none_or(|current| event.sequence >= current.sequence)
                {
                    latest = Some(event);
                }
            }
        }
        Ok(latest)
    }

    pub fn provider_session_answered_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_session_id: &str,
    ) -> Result<bool, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(false);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let answered_in_db = connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM history_answered_provider_sessions
                    WHERE session_id = ?1 AND agent_id = ?2 AND provider_session_id = ?3
                 )",
                params![session_id, agent_id, provider_session_id],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "check provider session history",
                message: error.to_string(),
            })?;
        if answered_in_db {
            return Ok(true);
        }
        Ok(self.any_pending_event_matching(|event| {
            event.session_id.as_deref() == Some(session_id)
                && event.agent_id.as_deref() == Some(agent_id)
                && event.kind == super::HistoryEventKind::ProviderOutput
                && event.provider_session_id.as_deref() == Some(provider_session_id)
        }))
    }

    /// The latest sequence where `provider_session_id` answered `agent_id` in
    /// `session_id` (including answers reconciled from the provider's external
    /// transcript). Returns `None` if this session never answered or its
    /// answers have been pruned by retention.
    pub fn load_latest_provider_session_output_sequence(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_session_id: &str,
    ) -> Result<Option<u64>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(None);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut latest = connection
            .query_row(
                "SELECT sequence
                 FROM history_events
                 WHERE session_id = ?1
                   AND agent_id = ?2
                   AND kind = 'provider_output'
                   AND (
                       json_extract(event_json, '$.provider_session_id') = ?3
                       OR json_extract(event_json, '$.metadata.external_provider_session_id') = ?3
                   )
                 ORDER BY sequence DESC
                 LIMIT 1",
                params![session_id, agent_id, provider_session_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map(|sequence| sequence.map(|value| value as u64))
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load latest provider session output sequence",
                message: error.to_string(),
            })?;
        if self.has_pending_events() {
            for event in self.pending_events_matching(|e| {
                e.session_id.as_deref() == Some(session_id)
                    && e.agent_id.as_deref() == Some(agent_id)
                    && e.kind == super::HistoryEventKind::ProviderOutput
                    && (e.provider_session_id.as_deref() == Some(provider_session_id)
                        || e.metadata
                            .get("external_provider_session_id")
                            .and_then(serde_json::Value::as_str)
                            == Some(provider_session_id))
            }) {
                latest = Some(latest.map_or(event.sequence, |prev| prev.max(event.sequence)));
            }
        }
        Ok(latest)
    }

    pub fn load_session_events_for_agent_sequence_range(
        &self,
        session_id: &str,
        agent_id: &str,
        sequence_start: u64,
        sequence_end: u64,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        #[cfg(any(test, feature = "test-support"))]
        self.count_agent_history_load();
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT event_json
                 FROM history_events
                 WHERE session_id = ?1
                   AND agent_id = ?2
                   AND sequence >= ?3
                   AND sequence <= ?4
                 ORDER BY sequence ASC",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare operational history range load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![
                session_id,
                agent_id,
                sequence_start as i64,
                sequence_end as i64
            ])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load operational history range events",
                message: error.to_string(),
            })?;
        let mut events = read_history_events_from_rows(session_id, &mut rows)?;
        #[cfg(any(test, feature = "test-support"))]
        self.range_cache.count_decoded(events.len());
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.as_deref() == Some(agent_id)
                    && event.sequence >= sequence_start
                    && event.sequence <= sequence_end
            });
            events = super::pending_spool::merge_events_asc(events, pending);
        }
        Ok(events)
    }

    /// The events of `load_session_events_for_agent_sequence_range`, loading only the rows written
    /// since the previous read of the same range.
    pub fn load_session_events_for_agent_sequence_range_incrementally(
        &self,
        session_id: &str,
        agent_id: &str,
        sequence_start: u64,
        sequence_end: u64,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        let key = super::range_cache::RangeKey {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            sequence_start,
            sequence_end,
        };
        let cached = self.range_cache.take(&key);
        let failed =
            |operation: &'static str, error: rusqlite::Error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation,
                message: error.to_string(),
            };
        let connection = self.lock_read_connection(Some(session_id))?;
        // Past the frontier the rows are the table's tail, which the unary plus makes the planner
        // walk; a range read the first time uses the sequence index.
        let (sql, from) = match cached.frontier {
            Some(frontier) => (
                "SELECT rowid, event_json
                 FROM history_events
                 WHERE rowid > ?1
                   AND +session_id = ?2
                   AND +agent_id = ?3
                   AND +sequence >= ?4
                   AND +sequence <= ?5
                 ORDER BY rowid ASC",
                frontier,
            ),
            None => (
                "SELECT rowid, event_json
                 FROM history_events
                 WHERE rowid > ?1
                   AND session_id = ?2
                   AND agent_id = ?3
                   AND sequence >= ?4
                   AND sequence <= ?5
                 ORDER BY sequence ASC, rowid ASC",
                0,
            ),
        };
        let mut statement = connection
            .prepare(sql)
            .map_err(|error| failed("prepare operational history incremental range load", error))?;
        let mut rows = statement
            .query(params![
                from,
                session_id,
                agent_id,
                sequence_start as i64,
                sequence_end as i64
            ])
            .map_err(|error| failed("load operational history incremental range", error))?;
        let mut found = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| failed("read operational history event", error))?
        {
            let rowid = row
                .get::<_, i64>(0)
                .map_err(|error| failed("read operational history event", error))?;
            let event_json = row
                .get::<_, String>(1)
                .map_err(|error| failed("read operational history event", error))?;
            let event = serde_json::from_str::<HistoryEvent>(&event_json).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "decode operational history event",
                    message: error.to_string(),
                }
            })?;
            found.push((rowid, event_json.len(), event));
        }
        #[cfg(any(test, feature = "test-support"))]
        self.range_cache.count_decoded(found.len());
        drop(rows);
        drop(statement);
        drop(connection);
        let mut events = self.range_cache.put(key, cached, found);
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.as_deref() == Some(agent_id)
                    && event.sequence >= sequence_start
                    && event.sequence <= sequence_end
            });
            events = super::pending_spool::merge_events_asc(events, pending);
        }
        Ok(events)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn rows_decoded(&self) -> u64 {
        self.range_cache.rows_decoded()
    }

    /// Select a completed prompt before reading its output. Newer streaming or
    /// cancelled turns must neither displace it nor contribute to its answer.
    pub fn completed_prompt_output(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let read_error = |error: rusqlite::Error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "load completed prompt output",
            message: error.to_string(),
        };
        let mut statement = connection
            .prepare(
                "WITH completed AS (
                    SELECT prompt_id, sequence FROM history_events
                    WHERE session_id = ?1 AND agent_id = ?2 AND kind = 'provider_status'
                      AND prompt_id IS NOT NULL AND (?3 IS NULL OR prompt_id = ?3)
                      AND json_extract(event_json, ?4) IS NOT NULL
                      AND json_extract(event_json, ?5) = 'completed'
                    ORDER BY sequence DESC LIMIT 1
                 )
                 SELECT output.event_json FROM completed
                 JOIN history_events AS output ON output.prompt_id = completed.prompt_id
                 WHERE output.session_id = ?1 AND output.agent_id = ?2
                   AND output.kind = 'provider_output' AND output.sequence < completed.sequence
                 ORDER BY output.sequence DESC LIMIT 128",
            )
            .map_err(read_error)?;
        let mut rows = statement
            .query(params![
                session_id,
                agent_id,
                prompt_id,
                format!("$.metadata.{}", super::PROMPT_SETTLED_AT_MS_METADATA_KEY),
                format!(
                    "$.metadata.{}",
                    super::PROMPT_SETTLEMENT_STATUS_METADATA_KEY
                ),
            ])
            .map_err(read_error)?;
        let mut events = read_history_events_from_rows(session_id, &mut rows)?;
        events.reverse();
        if self.has_pending_events() {
            let pending_settlement = self
                .pending_events_matching(|event| {
                    event.session_id.as_deref() == Some(session_id)
                        && event.agent_id.as_deref() == Some(agent_id)
                        && event.kind == super::HistoryEventKind::ProviderStatus
                        && event.prompt_id.is_some()
                        && prompt_id.is_none_or(|id| event.prompt_id.as_deref() == Some(id))
                        && event
                            .metadata
                            .contains_key(super::PROMPT_SETTLED_AT_MS_METADATA_KEY)
                        && event
                            .metadata
                            .get(super::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
                            .and_then(serde_json::Value::as_str)
                            == Some("completed")
                })
                .into_iter()
                .max_by_key(|event| event.sequence);
            let db_settlement = self.load_settlement_event(session_id, agent_id, prompt_id)?;
            let best_completed = match (
                db_settlement.filter(|e| {
                    e.metadata
                        .get(super::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
                        .and_then(serde_json::Value::as_str)
                        == Some("completed")
                }),
                pending_settlement,
            ) {
                (Some(a), Some(b)) => Some(if b.sequence >= a.sequence { b } else { a }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(completed) = best_completed {
                if let Some(completed_prompt_id) = completed.prompt_id.as_deref() {
                    let mut db_out =
                        self.prompt_output(session_id, agent_id, completed_prompt_id)?;
                    db_out.retain(|e| e.sequence < completed.sequence);
                    if db_out.len() > 128 {
                        let skip = db_out.len() - 128;
                        db_out.drain(..skip);
                    }
                    events = db_out;
                }
            }
        }
        Ok(events)
    }

    /// What the agent wrote for one prompt so far, settled or not: the text a turn that stopped early left.
    pub fn prompt_output(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let read_error = |error: rusqlite::Error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "load prompt output",
            message: error.to_string(),
        };
        let mut statement = connection
            .prepare(
                "SELECT event_json FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND prompt_id = ?3 AND kind = 'provider_output'
                 ORDER BY sequence DESC LIMIT 128",
            )
            .map_err(read_error)?;
        let mut rows = statement
            .query(params![session_id, agent_id, prompt_id])
            .map_err(read_error)?;
        let mut events = read_history_events_from_rows(session_id, &mut rows)?;
        events.reverse();
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.as_deref() == Some(agent_id)
                    && event.prompt_id.as_deref() == Some(prompt_id)
                    && event.kind == super::HistoryEventKind::ProviderOutput
            });
            if !pending.is_empty() {
                events = super::pending_spool::merge_events_asc(events, pending);
                if events.len() > 128 {
                    let skip = events.len() - 128;
                    events.drain(..skip);
                }
            }
        }
        Ok(events)
    }

    /// One prompt's own turns: its boundaries, what was steered into them and what the agent
    /// answered, up to the next prompt. Rows of any other prompt are left out. A recovery command
    /// the provider's transcript echoes continues the turn, as it does for the agent's task.
    pub fn prompt_turn_events(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        if self.has_pending_events() {
            let all = self.load_session_events(session_id, Some(agent_id))?;
            let own = format!("prompt:{prompt_id}");
            let resumed = super::resumed_prompt_merge_key(prompt_id);
            let boundaries: Vec<u64> = all
                .iter()
                .filter(|event| {
                    event.kind == super::HistoryEventKind::UserPrompt
                        && super::history_event_merge_key(event)
                            .is_some_and(|key| key == own || key == resumed)
                })
                .map(|event| event.sequence)
                .collect();
            let mut events = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for first in boundaries {
                let past = all
                    .iter()
                    .find(|event| {
                        event.sequence > first
                            && event.kind == super::HistoryEventKind::UserPrompt
                            && !super::history_event_merge_key(event).is_some_and(|key| {
                                key.starts_with(STEERING_PROMPT_MERGE_KEY_PREFIX)
                            })
                            && !event
                                .to_session_history_entry()
                                .is_some_and(|entry| entry.is_external_recovery_envelope())
                    })
                    .map_or(u64::MAX, |event| event.sequence);
                for event in &all {
                    if event.prompt_id.as_deref() == Some(prompt_id)
                        && event.sequence >= first
                        && event.sequence < past
                        && matches!(
                            event.kind,
                            super::HistoryEventKind::UserPrompt
                                | super::HistoryEventKind::ProviderOutput
                        )
                        && seen.insert(event.event_id.clone())
                    {
                        events.push(event.clone());
                    }
                }
            }
            return Ok(events);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let read_error = |error: rusqlite::Error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "load prompt turn",
            message: error.to_string(),
        };
        let boundaries = connection
            .prepare_cached(
                "SELECT sequence FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND merge_key IN (?3, ?4)
                   AND kind = 'user_prompt'
                 ORDER BY sequence",
            )
            .map_err(read_error)?
            .query_map(
                params![
                    session_id,
                    agent_id,
                    format!("prompt:{prompt_id}"),
                    super::resumed_prompt_merge_key(prompt_id),
                ],
                |row| row.get::<_, i64>(0),
            )
            .map_err(read_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(read_error)?;
        let mut next_prompt = connection
            .prepare_cached(
                "SELECT event_json, sequence FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND sequence > ?3
                   AND kind = 'user_prompt'
                   AND (merge_key IS NULL OR merge_key NOT LIKE ?4)
                 ORDER BY sequence LIMIT 1",
            )
            .map_err(read_error)?;
        let mut turn = connection
            .prepare_cached(
                "SELECT event_json FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND prompt_id = ?3
                   AND sequence >= ?4 AND sequence < ?5
                   AND kind IN ('user_prompt', 'provider_output')
                 ORDER BY sequence",
            )
            .map_err(read_error)?;
        let steering = format!("{STEERING_PROMPT_MERGE_KEY_PREFIX}%");
        let mut events = Vec::new();
        for first in boundaries {
            let mut past = first;
            loop {
                let next = next_prompt
                    .query_row(params![session_id, agent_id, past, steering], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                    })
                    .optional()
                    .map_err(read_error)?;
                let Some((event, sequence)) = next else {
                    past = i64::MAX;
                    break;
                };
                past = sequence;
                let event = serde_json::from_str::<HistoryEvent>(&event).map_err(|error| {
                    DaemonError::SessionHistoryFailed {
                        session_id: Some(session_id.to_string()),
                        operation: "decode the next prompt of a turn",
                        message: error.to_string(),
                    }
                })?;
                if !event
                    .to_session_history_entry()
                    .is_some_and(|entry| entry.is_external_recovery_envelope())
                {
                    break;
                }
            }
            let mut rows = turn
                .query(params![session_id, agent_id, prompt_id, first, past])
                .map_err(read_error)?;
            events.extend(read_history_events_from_rows(session_id, &mut rows)?);
        }
        Ok(events)
    }

    pub fn load_prompt_settlement_event(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        self.load_settlement_event(session_id, agent_id, Some(prompt_id))
    }

    /// How the last kernel follow-up turn of the task that prompt `prompt_id` began ended, when it
    /// ended after `after_sequence`.
    pub fn load_follow_up_settlement_event(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        after_sequence: u64,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(None);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let read_error = |error: rusqlite::Error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "load follow-up settlement history event",
            message: error.to_string(),
        };
        // A follow-up's id is the correction's, or one of the prefixes and a number, so a task whose
        // own id starts with this one's is not taken for it.
        let mut statement = connection
            .prepare(
                "SELECT event_json FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND sequence > ?3
                   AND kind = 'provider_status'
                   AND (prompt_id = ?6
                        OR EXISTS(SELECT 1 FROM json_each(?4) AS prefix
                                  WHERE substr(prompt_id, 1, length(prefix.value)) = prefix.value
                                    AND substr(prompt_id, length(prefix.value) + 1) GLOB '[0-9]*'
                                    AND substr(prompt_id, length(prefix.value) + 1) NOT GLOB '*[^0-9]*'))
                   AND json_extract(event_json, ?5) IS NOT NULL
                 ORDER BY sequence DESC LIMIT 1",
            )
            .map_err(read_error)?;
        let (numbered, correction) =
            crate::durable_state::agent_lifecycle::goals::follow_up_prompt_ids(prompt_id);
        let mut rows = statement
            .query(params![
                session_id,
                agent_id,
                i64::try_from(after_sequence).unwrap_or(i64::MAX),
                serde_json::json!(numbered).to_string(),
                format!("$.metadata.{}", super::PROMPT_SETTLED_AT_MS_METADATA_KEY),
                correction,
            ])
            .map_err(read_error)?;
        let mut latest = read_history_events_from_rows(session_id, &mut rows)?
            .into_iter()
            .next();
        if self.has_pending_events() {
            for event in self.pending_events_matching(|event| {
                if event.session_id.as_deref() != Some(session_id)
                    || event.agent_id.as_deref() != Some(agent_id)
                    || event.sequence <= after_sequence
                    || event.kind != super::HistoryEventKind::ProviderStatus
                    || !event
                        .metadata
                        .contains_key(super::PROMPT_SETTLED_AT_MS_METADATA_KEY)
                {
                    return false;
                }
                let Some(event_prompt_id) = event.prompt_id.as_deref() else {
                    return false;
                };
                event_prompt_id == correction
                    || numbered.iter().any(|prefix| {
                        event_prompt_id
                            .strip_prefix(prefix.as_str())
                            .is_some_and(|rest| {
                                !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
                            })
                    })
            }) {
                if latest
                    .as_ref()
                    .is_none_or(|current| event.sequence >= current.sequence)
                {
                    latest = Some(event);
                }
            }
        }
        Ok(latest)
    }

    pub fn load_latest_agent_settlement_event(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        self.load_settlement_event(session_id, agent_id, None)
    }

    /// When and how the prompt ended, if its end is stored.
    pub fn prompt_ending(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Option<PromptEnding>, DaemonError> {
        Ok(self
            .prompt_ending_with_run(session_id, agent_id, prompt_id)?
            .map(|(ending, _)| ending))
    }

    /// When and how the prompt ended, together with the provider run that settled it.
    pub fn prompt_ending_with_run(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Option<(PromptEnding, Option<String>)>, DaemonError> {
        let event = self.load_prompt_settlement_event(session_id, agent_id, prompt_id)?;
        Ok(event.and_then(|event| {
            let field = |key: &str| event.metadata.get(key).cloned();
            let ending = PromptEnding {
                ended_at_ms: field(super::PROMPT_SETTLED_AT_MS_METADATA_KEY)?.as_u64()?,
                status: serde_json::from_value(field(
                    super::PROMPT_SETTLEMENT_STATUS_METADATA_KEY,
                )?)
                .ok()?,
                outcome: serde_json::from_value(field(super::TURN_OUTCOME_METADATA_KEY)?).ok()?,
            };
            Some((ending, event.provider_run_id))
        }))
    }

    fn load_settlement_event(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(None);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT event_json
                 FROM history_events
                 WHERE session_id = ?1
                   AND agent_id = ?2
                   AND (?3 IS NULL OR prompt_id = ?3)
                   AND kind = 'provider_status'
                   AND json_extract(event_json, ?4) IS NOT NULL
                 ORDER BY sequence DESC
                 LIMIT 1",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare prompt settlement history load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![
                session_id,
                agent_id,
                prompt_id,
                format!("$.metadata.{}", super::PROMPT_SETTLED_AT_MS_METADATA_KEY),
            ])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load prompt settlement history event",
                message: error.to_string(),
            })?;
        let mut latest = read_history_events_from_rows(session_id, &mut rows)?
            .into_iter()
            .next();
        if self.has_pending_events() {
            for event in self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.as_deref() == Some(agent_id)
                    && prompt_id.is_none_or(|id| event.prompt_id.as_deref() == Some(id))
                    && event.kind == super::HistoryEventKind::ProviderStatus
                    && event
                        .metadata
                        .contains_key(super::PROMPT_SETTLED_AT_MS_METADATA_KEY)
            }) {
                if latest
                    .as_ref()
                    .is_none_or(|current| event.sequence >= current.sequence)
                {
                    latest = Some(event);
                }
            }
        }
        Ok(latest)
    }

    pub fn load_session_events(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id)
            || agent_id.is_some_and(|id| self.is_agent_purging(id))
        {
            return Ok(Vec::new());
        }
        #[cfg(any(test, feature = "test-support"))]
        if agent_id.is_some() {
            self.count_agent_history_load();
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let sql = if agent_id.is_some() {
            "SELECT event_json FROM history_events WHERE session_id = ?1 AND agent_id = ?2 ORDER BY sequence ASC"
        } else {
            "SELECT event_json FROM history_events WHERE session_id = ?1 ORDER BY sequence ASC"
        };
        let mut statement =
            connection
                .prepare(sql)
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "prepare operational history load",
                    message: error.to_string(),
                })?;
        let mut rows = if let Some(agent_id) = agent_id {
            statement.query(params![session_id, agent_id])
        } else {
            statement.query(params![session_id])
        }
        .map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "load operational history events",
            message: error.to_string(),
        })?;
        let mut events = read_history_events_from_rows(session_id, &mut rows)?;
        #[cfg(any(test, feature = "test-support"))]
        self.range_cache.count_decoded(events.len());
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && agent_id.is_none_or(|id| event.agent_id.as_deref() == Some(id))
                    && event
                        .agent_id
                        .as_deref()
                        .is_none_or(|id| !self.is_agent_purging(id))
            });
            events = super::pending_spool::merge_events_asc(events, pending);
        }
        Ok(events)
    }

    /// The agent's newest events, oldest first, up to about `max_bytes` of
    /// stored event data, and whether older events were left out. The read
    /// walks the agent's index from the newest row and stops at the budget,
    /// so it costs the same for any history length.
    pub fn load_newest_agent_events(
        &self,
        session_id: &str,
        agent_id: &str,
        max_bytes: usize,
    ) -> Result<(Vec<HistoryEvent>, bool), DaemonError> {
        self.load_newest_agent_events_since(session_id, agent_id, None, max_bytes)
    }

    /// The agent's newest events strictly after `after_sequence`, oldest first,
    /// up to about `max_bytes` of stored event data, and whether older events
    /// after `after_sequence` were left out.
    pub fn load_newest_agent_events_after_sequence(
        &self,
        session_id: &str,
        agent_id: &str,
        after_sequence: u64,
        max_bytes: usize,
    ) -> Result<(Vec<HistoryEvent>, bool), DaemonError> {
        self.load_newest_agent_events_since(session_id, agent_id, Some(after_sequence), max_bytes)
    }

    fn load_newest_agent_events_since(
        &self,
        session_id: &str,
        agent_id: &str,
        after_sequence: Option<u64>,
        max_bytes: usize,
    ) -> Result<(Vec<HistoryEvent>, bool), DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok((Vec::new(), false));
        }
        #[cfg(any(test, feature = "test-support"))]
        self.count_agent_history_load();
        let failed = |operation: &'static str| {
            move |error: rusqlite::Error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation,
                message: error.to_string(),
            }
        };
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(if after_sequence.is_some() {
                "SELECT event_json FROM history_events
                 WHERE session_id = ?1
                   AND agent_id = ?2
                   AND sequence > ?3
                 ORDER BY sequence DESC"
            } else {
                "SELECT event_json FROM history_events
                 WHERE session_id = ?1
                   AND agent_id = ?2
                 ORDER BY sequence DESC"
            })
            .map_err(failed("prepare newest operational history load"))?;
        let mut rows = match after_sequence {
            Some(after_sequence) => {
                statement.query(params![session_id, agent_id, after_sequence as i64])
            }
            None => statement.query(params![session_id, agent_id]),
        }
        .map_err(failed("load newest operational history events"))?;
        let (mut events, mut bytes) = (Vec::new(), 0);
        let mut seen = std::collections::HashSet::new();
        let mut has_older = false;
        if self.has_pending_events() {
            let mut pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.as_deref() == Some(agent_id)
                    && after_sequence.is_none_or(|after| event.sequence > after)
            });
            pending.sort_by_key(|a| std::cmp::Reverse(a.sequence));
            for event in pending {
                if bytes >= max_bytes {
                    has_older = true;
                    break;
                }
                let encoded_len = serde_json::to_string(&event)
                    .map(|json| json.len())
                    .unwrap_or(0);
                bytes += encoded_len;
                if seen.insert(event.event_id.clone()) {
                    events.push(event);
                }
            }
        }
        if !has_older {
            while let Some(row) = rows
                .next()
                .map_err(failed("read operational history event"))?
            {
                if bytes >= max_bytes {
                    has_older = true;
                    break;
                }
                let event_json = row
                    .get::<_, String>(0)
                    .map_err(failed("read operational history event"))?;
                let event = serde_json::from_str::<HistoryEvent>(&event_json).map_err(|error| {
                    DaemonError::SessionHistoryFailed {
                        session_id: Some(session_id.to_string()),
                        operation: "decode operational history event",
                        message: error.to_string(),
                    }
                })?;
                if seen.is_empty() || seen.insert(event.event_id.clone()) {
                    bytes += event_json.len();
                    events.push(event);
                }
            }
        }
        events.sort_by_key(|event| event.sequence);
        Ok((events, has_older))
    }

    /// The tool rows one provider run wrote, oldest first.
    pub fn load_provider_tool_entries_for_run(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<Vec<SessionHistoryEntry>, DaemonError> {
        self.load_provider_tool_entries(session_id, provider_run_id, None)
    }

    /// Background calls retain the prompt that launched them, including their late exit rows.
    pub fn load_provider_tool_entries_for_prompt(
        &self,
        session_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
    ) -> Result<Vec<SessionHistoryEntry>, DaemonError> {
        self.load_provider_tool_entries(session_id, provider_run_id, Some(prompt_id))
    }

    pub fn foreground_command_interrupted_by_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<bool, DaemonError> {
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(false);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let in_db: bool = connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM history_events
                    WHERE session_id=?1 AND agent_id=?2 AND prompt_id=?3 AND kind='provider_tool'
                      AND CASE WHEN json_valid(json_extract(event_json,'$.content'))
                               THEN json_extract(json_extract(event_json,'$.content'),'$.error')=?4
                          END
                )",
                params![
                    session_id,
                    agent_id,
                    prompt_id,
                    crate::app::FOREGROUND_COMMAND_RESTART_REASON
                ],
                |row| row.get(0),
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_owned()),
                operation: "read foreground command restart outcome",
                message: error.to_string(),
            })?;
        if in_db {
            return Ok(true);
        }
        Ok(self.any_pending_event_matching(|event| {
            event.session_id.as_deref() == Some(session_id)
                && event.agent_id.as_deref() == Some(agent_id)
                && event.prompt_id.as_deref() == Some(prompt_id)
                && event.kind == super::HistoryEventKind::ProviderTool
                && event
                    .content
                    .as_deref()
                    .and_then(|content| serde_json::from_str::<serde_json::Value>(content).ok())
                    .and_then(|val| {
                        val.get("error")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                    .as_deref()
                    == Some(crate::app::FOREGROUND_COMMAND_RESTART_REASON)
        }))
    }

    fn load_provider_tool_entries(
        &self,
        session_id: &str,
        provider_run_id: &str,
        prompt_id: Option<&str>,
    ) -> Result<Vec<SessionHistoryEntry>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) {
            return Ok(Vec::new());
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT event_json FROM history_events
                 WHERE session_id = ?1 AND provider_run_id = ?2 AND kind = 'provider_tool'
                   AND (?3 IS NULL OR prompt_id = ?3)
                 ORDER BY sequence ASC",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare provider run tool load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![session_id, provider_run_id, prompt_id])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load provider run tools",
                message: error.to_string(),
            })?;
        let mut events = read_history_events_from_rows(session_id, &mut rows)?;
        if self.has_pending_events() {
            let pending = self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.provider_run_id.as_deref() == Some(provider_run_id)
                    && event.kind == super::HistoryEventKind::ProviderTool
                    && prompt_id.is_none_or(|id| event.prompt_id.as_deref() == Some(id))
            });
            events = super::pending_spool::merge_events_asc(events, pending);
        }
        Ok(events
            .into_iter()
            .filter_map(|event| event.to_session_history_entry())
            .collect())
    }

    /// The turn and prompt a tool call first appeared in: later rows of the
    /// same call (a background command ending) stay in that turn.
    /// A background command's later rows (it ended, or its provider process
    /// did) belong to the turn that started it, not to the prompt active when
    /// the kernel learns of the end. Turns are sequence ranges, so such a row
    /// takes the place of the call's newest stored row and keeps its
    /// attribution. Returns that row; none means `entry` is appended as usual.
    pub fn keep_background_tool_row_in_its_turn(
        &self,
        entry: &SessionHistoryEntry,
        context: &HistoryEventTurnContext,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        if entry.kind != SessionHistoryEntryKind::ProviderTool
            || !entry.text.contains("\"background\":true")
        {
            return Ok(None);
        }
        let Some((merge_key, provider_run_id)) = entry
            .merge_key
            .as_deref()
            .zip(entry.provider_run_id.as_deref())
        else {
            return Ok(None);
        };
        let Some(prompt_id) =
            self.first_prompt_of_provider_tool(&entry.session_id, provider_run_id, merge_key)?
        else {
            return Ok(None);
        };
        if context.prompt_id.as_deref() == Some(prompt_id.as_str()) {
            return Ok(None);
        }
        self.replace_latest_transcript_by_merge_key(
            &entry.session_id,
            entry.agent_id.as_deref(),
            merge_key,
            entry,
            context.clone(),
        )
    }

    /// The prompt whose turn a tool call first appeared in.
    fn first_prompt_of_provider_tool(
        &self,
        session_id: &str,
        provider_run_id: &str,
        merge_key: &str,
    ) -> Result<Option<String>, DaemonError> {
        if self.is_session_purging(session_id) {
            return Ok(None);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let from_db = connection
            .query_row(
                "SELECT prompt_id FROM history_events
                 WHERE session_id = ?1 AND provider_run_id = ?2 AND kind = 'provider_tool'
                   AND merge_key = ?3
                 ORDER BY sequence ASC LIMIT 1",
                params![session_id, provider_run_id, merge_key],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load the first prompt of a provider tool",
                message: error.to_string(),
            })?;
        if from_db.is_some() || !self.has_pending_events() {
            return Ok(from_db);
        }
        Ok(self
            .pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.provider_run_id.as_deref() == Some(provider_run_id)
                    && event.kind == super::HistoryEventKind::ProviderTool
                    && super::history_event_merge_key(event) == Some(merge_key)
            })
            .into_iter()
            .min_by_key(|event| event.sequence)
            .and_then(|event| event.prompt_id))
    }

    /// The newest transcript row of `agent_id` whose merge key starts with `prefix`.
    pub fn latest_transcript_by_merge_key_prefix(
        &self,
        session_id: &str,
        agent_id: &str,
        prefix: &str,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(None);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let found = connection
            .query_row(
                "SELECT event_json FROM history_events
                 WHERE session_id = ?1 AND agent_id = ?2 AND substr(merge_key, 1, length(?3)) = ?3
                 ORDER BY sequence DESC LIMIT 1",
                params![session_id, agent_id, prefix],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load the newest row of a merge key prefix",
                message: error.to_string(),
            })?;
        let mut latest = found
            .map(|json| {
                serde_json::from_str::<HistoryEvent>(&json).map_err(|error| {
                    DaemonError::SessionHistoryFailed {
                        session_id: Some(session_id.to_string()),
                        operation: "decode the newest row of a merge key prefix",
                        message: error.to_string(),
                    }
                })
            })
            .transpose()?;
        if self.has_pending_events() {
            for event in self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.as_deref() == Some(agent_id)
                    && super::history_event_merge_key(event)
                        .is_some_and(|key| key.starts_with(prefix))
            }) {
                if latest
                    .as_ref()
                    .is_none_or(|current| event.sequence >= current.sequence)
                {
                    latest = Some(event);
                }
            }
        }
        Ok(latest)
    }

    /// The provider runs, with their agents, that wrote a tool row which may
    /// mark a background command; the caller reads their rows to decide.
    pub fn provider_runs_with_background_tools(
        &self,
        session_id: &str,
    ) -> Result<Vec<(String, String)>, DaemonError> {
        if self.is_session_purging(session_id) {
            return Ok(Vec::new());
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT DISTINCT provider_run_id, agent_id FROM history_events
                 WHERE session_id = ?1 AND kind = 'provider_tool'
                   AND provider_run_id IS NOT NULL AND agent_id IS NOT NULL
                   AND instr(event_json, 'background') > 0",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare background provider tool run lookup",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query_map(params![session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load background provider tool runs",
                message: error.to_string(),
            })?;
        if self.has_pending_events() {
            for event in self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.kind == super::HistoryEventKind::ProviderTool
                    && event.provider_run_id.is_some()
                    && event.agent_id.is_some()
                    && event
                        .content
                        .as_deref()
                        .is_some_and(|c| c.contains("background"))
            }) {
                if let (Some(run_id), Some(agent_id)) = (event.provider_run_id, event.agent_id) {
                    let pair = (run_id, agent_id);
                    if !rows.contains(&pair) {
                        rows.push(pair);
                    }
                }
            }
        }
        Ok(rows)
    }

    pub fn load_session_history_entries(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
    ) -> Result<Vec<SessionHistoryEntry>, DaemonError> {
        let events = self.load_session_events(session_id, agent_id)?;
        Ok(events
            .into_iter()
            .filter_map(|event| event.to_session_history_entry())
            .filter(|entry| !entry.is_external_provider_observed_state_signal())
            .collect())
    }

    /// What `load_session_history_entries` returns, reduced to what `prompt`'s answer reads: the
    /// rows from its first boundary to the first other prompt after its last one, and before them
    /// the managed original of any item an import replayed inside. Empty without a boundary.
    pub fn load_prompt_turn_history_entries(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Vec<SessionHistoryEntry>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        if self.has_pending_events() {
            let all = self.load_session_events(session_id, Some(agent_id))?;
            let own = format!("prompt:{prompt_id}");
            let steered = super::steering_prompt_merge_key(prompt_id);
            let resumed = super::resumed_prompt_merge_key(prompt_id);
            let mut first: Option<u64> = None;
            let mut last: Option<u64> = None;
            for event in &all {
                if event.kind == super::HistoryEventKind::UserPrompt
                    && super::history_event_merge_key(event)
                        .is_some_and(|k| k == own || k == steered || k == resumed)
                {
                    first = Some(first.map_or(event.sequence, |prev| prev.min(event.sequence)));
                    last = Some(last.map_or(event.sequence, |prev| prev.max(event.sequence)));
                }
            }
            let (Some(first), Some(last)) = (first, last) else {
                return Ok(Vec::new());
            };
            let mut entries = Vec::new();
            let mut start_is_external = None;
            for event in &all {
                if event.sequence < first {
                    continue;
                }
                let Some(entry) = event
                    .to_session_history_entry()
                    .filter(|entry| !entry.is_external_provider_observed_state_signal())
                else {
                    continue;
                };
                if start_is_external.is_none() && event.sequence == first {
                    start_is_external = Some(entry.is_external_provider_observed());
                }
                let next_prompt = entry.kind == SessionHistoryEntryKind::UserPrompt
                    && !entry.is_external_recovery_envelope()
                    && !entry
                        .merge_key
                        .as_deref()
                        .is_some_and(|key| key.starts_with(STEERING_PROMPT_MERGE_KEY_PREFIX))
                    && (start_is_external.unwrap_or(false)
                        || !entry.is_external_provider_observed());
                if next_prompt && event.sequence > last {
                    break;
                }
                entries.push(entry);
            }
            return Ok(entries);
        }
        let read_error = |error: rusqlite::Error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "load prompt turn history",
            message: error.to_string(),
        };
        let decode = |row: &rusqlite::Row<'_>| -> Result<Option<SessionHistoryEntry>, DaemonError> {
            #[cfg(any(test, feature = "test-support"))]
            self.range_cache.count_decoded(1);
            let json = row.get::<_, String>(0).map_err(read_error)?;
            let event = serde_json::from_str::<HistoryEvent>(&json).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "decode prompt turn history",
                    message: error.to_string(),
                }
            })?;
            Ok(event
                .to_session_history_entry()
                .filter(|entry| !entry.is_external_provider_observed_state_signal()))
        };
        let connection = self.lock_read_connection(Some(session_id))?;
        let own = format!("prompt:{prompt_id}");
        let steered = super::steering_prompt_merge_key(prompt_id);
        let resumed = super::resumed_prompt_merge_key(prompt_id);
        let (first, last) = connection
            .prepare_cached(PROMPT_TURN_BOUNDARIES_SQL)
            .map_err(read_error)?
            .query_row(
                params![session_id, agent_id, own, steered, resumed],
                |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
            )
            .map_err(read_error)?;
        let (Some(first), Some(last)) = (first, last) else {
            return Ok(Vec::new());
        };
        let mut turn = connection
            .prepare_cached(PROMPT_TURN_ROWS_SQL)
            .map_err(read_error)?;
        let mut rows = turn
            .query(params![session_id, agent_id, first])
            .map_err(read_error)?;
        let mut entries = Vec::new();
        let mut start_is_external = None;
        while let Some(row) = rows.next().map_err(read_error)? {
            let row_sequence = row.get::<_, i64>(1).map_err(read_error)?;
            let Some(entry) = decode(row)? else { continue };
            if start_is_external.is_none() && row_sequence == first {
                start_is_external = Some(entry.is_external_provider_observed());
            }
            let next_prompt = entry.kind == SessionHistoryEntryKind::UserPrompt
                && !entry.is_external_recovery_envelope()
                && !entry
                    .merge_key
                    .as_deref()
                    .is_some_and(|key| key.starts_with(STEERING_PROMPT_MERGE_KEY_PREFIX))
                && (start_is_external.unwrap_or(false) || !entry.is_external_provider_observed());
            if next_prompt && row_sequence > last {
                break;
            }
            entries.push(entry);
        }
        let replayed = entries
            .iter()
            .filter(|entry| {
                entry.kind == SessionHistoryEntryKind::ProviderOutput
                    && entry.is_external_provider_observed()
            })
            .filter_map(|entry| entry.merge_key.as_deref())
            .filter_map(super::parse_external_provider_observed_id)
            .map(|id| id.provider_turn_id)
            .collect::<std::collections::BTreeSet<_>>();
        let mut managed = connection
            .prepare_cached(MANAGED_OUTPUT_SQL)
            .map_err(read_error)?;
        let mut originals = Vec::new();
        for item in replayed {
            let mut rows = managed
                .query(params![session_id, agent_id, item])
                .map_err(read_error)?;
            while let Some(row) = rows.next().map_err(read_error)? {
                if let Some(entry) =
                    decode(row)?.filter(|entry| !entry.is_external_provider_observed())
                {
                    originals.push(entry);
                    break;
                }
            }
        }
        // Ahead of the boundary they are outside the turn and only name its replayed items.
        originals.append(&mut entries);
        Ok(originals)
    }

    /// How SQLite answers each statement of `load_prompt_turn_history_entries`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn prompt_turn_query_plans(&self) -> Vec<String> {
        let connection = self.lock_read_connection(None).unwrap();
        [
            PROMPT_TURN_BOUNDARIES_SQL,
            PROMPT_TURN_ROWS_SQL,
            MANAGED_OUTPUT_SQL,
        ]
        .into_iter()
        .map(|sql| {
            let mut plan = connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let blank = vec![""; plan.parameter_count()];
            let steps = plan
                .query_map(rusqlite::params_from_iter(blank), |row| {
                    row.get::<_, String>(3)
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            steps.join("; ")
        })
        .collect()
    }

    pub fn load_external_import_history_index(
        &self,
        session_id: &str,
        agent_id: &str,
        external_merge_key_prefix: &str,
    ) -> Result<ExternalImportHistoryIndex, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(ExternalImportHistoryIndex {
                chariox_owned_prompts: Vec::new(),
                external_entries_by_merge_key: BTreeMap::new(),
            });
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let like_pattern = format!("%{external_merge_key_prefix}%");
        let mut statement = connection
            .prepare(
                "SELECT kind, content, metadata_text, event_json
                 FROM history_events
                 WHERE session_id = ?1
                   AND agent_id = ?2
                   AND (kind = 'user_prompt' OR metadata_text LIKE ?3)
                 ORDER BY sequence ASC",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare external import history entry index load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![session_id, agent_id, like_pattern])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load external import history entry index",
                message: error.to_string(),
            })?;
        let mut chariox_owned_prompts = Vec::new();
        let mut external_entries_by_merge_key = BTreeMap::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "read external import history entry index",
                message: error.to_string(),
            })?
        {
            let kind =
                row.get::<_, String>(0)
                    .map_err(|error| DaemonError::SessionHistoryFailed {
                        session_id: Some(session_id.to_string()),
                        operation: "decode external import history entry index kind",
                        message: error.to_string(),
                    })?;
            let content = row.get::<_, Option<String>>(1).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "decode external import history entry index content",
                    message: error.to_string(),
                }
            })?;
            let metadata_text = row.get::<_, Option<String>>(2).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "decode external import history entry index metadata",
                    message: error.to_string(),
                }
            })?;
            let event_json =
                row.get::<_, String>(3)
                    .map_err(|error| DaemonError::SessionHistoryFailed {
                        session_id: Some(session_id.to_string()),
                        operation: "decode external import history entry index event json",
                        message: error.to_string(),
                    })?;
            let metadata_text = metadata_text.unwrap_or_default();
            let history_entry = serde_json::from_str::<HistoryEvent>(&event_json)
                .ok()
                .and_then(|event| event.to_session_history_entry());
            let external_observation = history_entry
                .as_ref()
                .and_then(|entry| entry.external_observation.clone());
            if kind == "user_prompt"
                && history_user_prompt_counts_as_chariox_owned(
                    history_entry.as_ref(),
                    &metadata_text,
                )
            {
                if let Some(content) = content.clone() {
                    chariox_owned_prompts.push(content);
                }
            }
            let Some(kind) = session_history_kind_from_key(&kind) else {
                continue;
            };
            let Some(content) = content else {
                continue;
            };
            for line in metadata_text.lines() {
                if line.starts_with(external_merge_key_prefix)
                    && !external_provider_observed_merge_key_with_prefix_is_state_signal(
                        external_merge_key_prefix,
                        line,
                    )
                {
                    external_entries_by_merge_key.insert(
                        line.to_string(),
                        ExternalImportHistoryEntry {
                            kind,
                            text: content.clone(),
                            external_provider: history_entry
                                .as_ref()
                                .and_then(|entry| entry.external_provider.clone()),
                            external_provider_session_id: history_entry
                                .as_ref()
                                .and_then(|entry| entry.external_provider_session_id.clone()),
                            external_provider_turn_id: history_entry
                                .as_ref()
                                .and_then(|entry| entry.external_provider_turn_id.clone()),
                            observed_at_ms: history_entry
                                .as_ref()
                                .and_then(|entry| entry.observed_at_ms),
                            external_observation: external_observation.clone(),
                        },
                    );
                }
            }
        }
        Ok(ExternalImportHistoryIndex {
            chariox_owned_prompts,
            external_entries_by_merge_key,
        })
    }

    pub fn load_chariox_owned_prompts(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Vec<CharioxOwnedPrompt>, DaemonError> {
        self.delay_read_if_configured();
        if self.is_session_purging(session_id) || self.is_agent_purging(agent_id) {
            return Ok(Vec::new());
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        let mut statement = connection
            .prepare(
                "SELECT content, metadata_text, event_json
                 FROM history_events
                 WHERE session_id = ?1
                   AND agent_id = ?2
                   AND kind = 'user_prompt'
                 ORDER BY sequence ASC",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "prepare chariox-owned prompt history load",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![session_id, agent_id])
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "load chariox-owned prompt history",
                message: error.to_string(),
            })?;
        let mut prompts = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "read chariox-owned prompt history",
                message: error.to_string(),
            })?
        {
            let content = row.get::<_, Option<String>>(0).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "decode chariox-owned prompt content",
                    message: error.to_string(),
                }
            })?;
            let metadata_text = row.get::<_, Option<String>>(1).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "decode chariox-owned prompt metadata",
                    message: error.to_string(),
                }
            })?;
            let event_json =
                row.get::<_, String>(2)
                    .map_err(|error| DaemonError::SessionHistoryFailed {
                        session_id: Some(session_id.to_string()),
                        operation: "decode chariox-owned prompt event json",
                        message: error.to_string(),
                    })?;
            let metadata_text = metadata_text.unwrap_or_default();
            let history_entry = serde_json::from_str::<HistoryEvent>(&event_json)
                .ok()
                .and_then(|event| event.to_session_history_entry());
            if !history_user_prompt_counts_as_chariox_owned(history_entry.as_ref(), &metadata_text)
            {
                continue;
            }
            if let Some(text) = content {
                let attachment_paths = history_entry
                    .iter()
                    .flat_map(|entry| &entry.attachments)
                    .filter_map(|attachment| attachment.local_path())
                    .collect();
                prompts.push(CharioxOwnedPrompt {
                    text,
                    attachment_paths,
                });
            }
        }
        if self.has_pending_events() {
            for event in self.pending_events_matching(|event| {
                event.session_id.as_deref() == Some(session_id)
                    && event.agent_id.as_deref() == Some(agent_id)
                    && event.kind == super::HistoryEventKind::UserPrompt
            }) {
                let metadata_text = super::searchable_metadata(&event);
                let history_entry = event.to_session_history_entry();
                if !history_user_prompt_counts_as_chariox_owned(
                    history_entry.as_ref(),
                    &metadata_text,
                ) {
                    continue;
                }
                if let Some(text) = event.content {
                    let attachment_paths = history_entry
                        .iter()
                        .flat_map(|entry| &entry.attachments)
                        .filter_map(|attachment| attachment.local_path())
                        .collect();
                    let candidate = CharioxOwnedPrompt {
                        text,
                        attachment_paths,
                    };
                    if !prompts.contains(&candidate) {
                        prompts.push(candidate);
                    }
                }
            }
        }
        Ok(prompts)
    }

    pub fn has_session_events(&self, session_id: &str) -> Result<bool, DaemonError> {
        if self.is_session_purging(session_id) {
            return Ok(false);
        }
        if self.any_pending_event_matching(|event| event.session_id.as_deref() == Some(session_id))
        {
            return Ok(true);
        }
        let connection = self.lock_read_connection(Some(session_id))?;
        connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM history_events WHERE session_id = ?1 LIMIT 1)",
                params![session_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|value| value != 0)
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "check operational session history",
                message: error.to_string(),
            })
    }

    pub fn legacy_fallback_disabled(&self, session_id: &str) -> Result<bool, DaemonError> {
        let connection = self.lock_read_connection(Some(session_id))?;
        connection
            .query_row(
                "SELECT legacy_fallback_disabled_at_ms IS NOT NULL
                 FROM history_session_markers
                 WHERE session_id = ?1",
                params![session_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|value| value != 0)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(false),
                error => Err(DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "check legacy history fallback marker",
                    message: error.to_string(),
                }),
            })
    }
}

fn session_history_kind_from_key(kind: &str) -> Option<SessionHistoryEntryKind> {
    match kind {
        "user_prompt" => Some(SessionHistoryEntryKind::UserPrompt),
        "provider_output" => Some(SessionHistoryEntryKind::ProviderOutput),
        "provider_reasoning" => Some(SessionHistoryEntryKind::ProviderReasoning),
        "provider_tool" => Some(SessionHistoryEntryKind::ProviderTool),
        "provider_error" => Some(SessionHistoryEntryKind::ProviderError),
        "provider_status" => Some(SessionHistoryEntryKind::ProviderStatus),
        "context_compacted" => Some(SessionHistoryEntryKind::ContextCompacted),
        "notice" => Some(SessionHistoryEntryKind::Notice),
        _ => None,
    }
}

fn history_user_prompt_counts_as_chariox_owned(
    entry: Option<&SessionHistoryEntry>,
    metadata_text: &str,
) -> bool {
    match entry.and_then(|entry| entry.prompt_origin) {
        Some(PromptOrigin::External) => false,
        Some(_) => true,
        None => !SessionHistoryEntrySource::metadata_text_contains_external_provider_observed(
            metadata_text,
        ),
    }
}

fn read_history_events_from_rows(
    session_id: &str,
    rows: &mut rusqlite::Rows<'_>,
) -> Result<Vec<HistoryEvent>, DaemonError> {
    let mut events = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "read operational history event",
            message: error.to_string(),
        })?
    {
        let event_json =
            row.get::<_, String>(0)
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "read operational history event",
                    message: error.to_string(),
                })?;
        let event = serde_json::from_str::<HistoryEvent>(&event_json).map_err(|error| {
            DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "decode operational history event",
                message: error.to_string(),
            }
        })?;
        events.push(event);
    }
    Ok(events)
}
