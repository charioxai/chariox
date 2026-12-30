use rusqlite::params;

use crate::error::DaemonError;

use super::{unix_epoch_ms, HistoryEvent, OperationalHistoryStore};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryArchiveOutboxItem {
    pub event: HistoryEvent,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// Fixed small page size used when scanning `history_archive_outbox` while a Room is being
/// purged, so `self.connection` is held for at most one tiny page at a time and concurrent
/// history writes never wait behind a large purging Room.
const ARCHIVE_OUTBOX_PURGE_FILTER_PAGE_SIZE: usize = 32;

impl OperationalHistoryStore {
    pub fn enqueue_archive_events(&self, events: &[HistoryEvent]) -> Result<(), DaemonError> {
        if events.is_empty() {
            return Ok(());
        }
        let now = unix_epoch_ms();
        let connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "lock history archive outbox",
                    message: error.to_string(),
                })?;
        for event in events {
            if event
                .session_id
                .as_deref()
                .is_some_and(|session_id| self.is_session_purging(session_id))
                || event
                    .agent_id
                    .as_deref()
                    .is_some_and(|agent_id| self.is_agent_purging(agent_id))
            {
                continue;
            }
            let event_json = serde_json::to_string(event).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: event.session_id.clone(),
                    operation: "encode history archive outbox event",
                    message: error.to_string(),
                }
            })?;
            connection
                .execute(
                    "INSERT INTO history_archive_outbox (
                        event_id,
                        event_json,
                        attempts,
                        last_error,
                        archived_at_ms,
                        created_at_ms,
                        updated_at_ms
                    ) VALUES (?1, ?2, 0, NULL, NULL, ?3, ?3)
                     ON CONFLICT(event_id) DO UPDATE SET
                         event_json = excluded.event_json,
                         attempts = 0,
                         last_error = NULL,
                         updated_at_ms = excluded.updated_at_ms
                     WHERE history_archive_outbox.archived_at_ms IS NULL",
                    params![event.event_id.as_str(), event_json, now as i64],
                )
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: event.session_id.clone(),
                    operation: "enqueue history archive outbox event",
                    message: error.to_string(),
                })?;
        }
        Ok(())
    }

    pub fn load_pending_archive_events(
        &self,
        limit: usize,
    ) -> Result<Vec<HistoryArchiveOutboxItem>, DaemonError> {
        self.load_pending_archive_events_with_page_hook(limit, |_| {})
    }

    /// Loads up to `limit` pending archive outbox items, skipping rows belonging to a currently
    /// purging Room or agent. Locks `self.connection` for at most one small page at a time and
    /// decodes JSON outside the lock so concurrent history writes can acquire the connection
    /// between pages.
    pub fn load_pending_archive_events_with_page_hook(
        &self,
        limit: usize,
        mut on_page_released: impl FnMut(usize),
    ) -> Result<Vec<HistoryArchiveOutboxItem>, DaemonError> {
        let target_limit = limit.clamp(1, 500);
        let mut items = Vec::new();
        let mut cursor: Option<(i64, String)> = None;
        let mut pages_read = 0usize;
        loop {
            let filtering_purging = self.has_purging_sessions();
            let remaining = target_limit.saturating_sub(items.len()).max(1);
            let page_limit = if filtering_purging {
                remaining.min(ARCHIVE_OUTBOX_PURGE_FILTER_PAGE_SIZE)
            } else {
                remaining
            };
            // Acquire `self.connection` only for one bounded page read and drop it before JSON
            // decoding or filtering so concurrent agent history appends never stall.
            let raw_rows: Vec<(String, String, u32, Option<String>, i64, u64)> = {
                let connection =
                    self.connection
                        .lock()
                        .map_err(|error| DaemonError::SessionHistoryFailed {
                            session_id: None,
                            operation: "lock history archive outbox",
                            message: error.to_string(),
                        })?;
                let mut statement = if cursor.is_some() {
                    connection.prepare(
                        "SELECT event_id, event_json, attempts, last_error, created_at_ms, updated_at_ms
                         FROM history_archive_outbox
                         WHERE archived_at_ms IS NULL
                           AND (created_at_ms > ?1 OR (created_at_ms = ?1 AND event_id > ?2))
                         ORDER BY created_at_ms ASC, event_id ASC
                         LIMIT ?3",
                    )
                } else {
                    connection.prepare(
                        "SELECT event_id, event_json, attempts, last_error, created_at_ms, updated_at_ms
                         FROM history_archive_outbox
                         WHERE archived_at_ms IS NULL
                         ORDER BY created_at_ms ASC, event_id ASC
                         LIMIT ?1",
                    )
                }
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "prepare history archive outbox load",
                    message: error.to_string(),
                })?;
                let mut rows =
                    if let Some((cursor_created_at_ms, cursor_event_id)) = cursor.as_ref() {
                        statement.query(params![
                            *cursor_created_at_ms,
                            cursor_event_id.as_str(),
                            page_limit as i64
                        ])
                    } else {
                        statement.query(params![page_limit as i64])
                    }
                    .map_err(|error| DaemonError::SessionHistoryFailed {
                        session_id: None,
                        operation: "load history archive outbox",
                        message: error.to_string(),
                    })?;
                let mut page = Vec::with_capacity(page_limit);
                while let Some(row) =
                    rows.next()
                        .map_err(|error| DaemonError::SessionHistoryFailed {
                            session_id: None,
                            operation: "read history archive outbox row",
                            message: error.to_string(),
                        })?
                {
                    let event_id = row.get::<_, String>(0).map_err(|error| {
                        DaemonError::SessionHistoryFailed {
                            session_id: None,
                            operation: "read history archive outbox event id",
                            message: error.to_string(),
                        }
                    })?;
                    let event_json = row.get::<_, String>(1).map_err(|error| {
                        DaemonError::SessionHistoryFailed {
                            session_id: None,
                            operation: "read history archive outbox event",
                            message: error.to_string(),
                        }
                    })?;
                    let attempts = row.get::<_, i64>(2).unwrap_or_default().max(0) as u32;
                    let last_error = row.get::<_, Option<String>>(3).unwrap_or_default();
                    let created_at_raw = row.get::<_, i64>(4).unwrap_or_default();
                    let updated_at_ms = row.get::<_, i64>(5).unwrap_or_default().max(0) as u64;
                    page.push((
                        event_id,
                        event_json,
                        attempts,
                        last_error,
                        created_at_raw,
                        updated_at_ms,
                    ));
                }
                page
            };

            pages_read += 1;
            let batch_rows = raw_rows.len();
            let mut last_key: Option<(i64, String)> = None;
            for (event_id, event_json, attempts, last_error, created_at_raw, updated_at_ms) in
                raw_rows
            {
                last_key = Some((created_at_raw, event_id));
                let event = serde_json::from_str::<HistoryEvent>(&event_json).map_err(|error| {
                    DaemonError::SessionHistoryFailed {
                        session_id: None,
                        operation: "decode history archive outbox event",
                        message: error.to_string(),
                    }
                })?;
                if (filtering_purging || self.has_purging_sessions())
                    && (event
                        .session_id
                        .as_deref()
                        .is_some_and(|session_id| self.is_session_purging(session_id))
                        || event
                            .agent_id
                            .as_deref()
                            .is_some_and(|agent_id| self.is_agent_purging(agent_id)))
                {
                    continue;
                }
                items.push(HistoryArchiveOutboxItem {
                    event,
                    attempts,
                    last_error,
                    created_at_ms: created_at_raw.max(0) as u64,
                    updated_at_ms,
                });
                if items.len() >= target_limit {
                    return Ok(items);
                }
            }
            if batch_rows < page_limit || last_key.is_none() {
                break;
            }
            on_page_released(pages_read);
            if self.has_waiting_appends() {
                std::thread::yield_now();
            }
            cursor = last_key;
        }
        Ok(items)
    }

    pub fn mark_archive_events_accepted(&self, event_ids: &[String]) -> Result<(), DaemonError> {
        if event_ids.is_empty() {
            return Ok(());
        }
        let now = unix_epoch_ms();
        let connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "lock history archive outbox",
                    message: error.to_string(),
                })?;
        for event_id in event_ids {
            connection
                .execute(
                    "UPDATE history_archive_outbox
                     SET archived_at_ms = ?2, updated_at_ms = ?2, last_error = NULL
                     WHERE event_id = ?1",
                    params![event_id.as_str(), now as i64],
                )
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "mark history archive outbox accepted",
                    message: error.to_string(),
                })?;
        }
        Ok(())
    }

    pub fn mark_archive_events_failed(
        &self,
        event_ids: &[String],
        message: &str,
    ) -> Result<(), DaemonError> {
        if event_ids.is_empty() {
            return Ok(());
        }
        let now = unix_epoch_ms();
        let connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "lock history archive outbox",
                    message: error.to_string(),
                })?;
        for event_id in event_ids {
            connection
                .execute(
                    "UPDATE history_archive_outbox
                     SET attempts = attempts + 1, last_error = ?2, updated_at_ms = ?3
                     WHERE event_id = ?1 AND archived_at_ms IS NULL",
                    params![event_id.as_str(), message, now as i64],
                )
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "mark history archive outbox failed",
                    message: error.to_string(),
                })?;
        }
        Ok(())
    }
}
