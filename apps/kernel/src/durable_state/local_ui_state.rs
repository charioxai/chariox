// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Durable machine-local owner UI continuity state (row 1439).
//!
//! Keeps one owner-scoped record (Desk order/selection and unsent composer drafts for this
//! kernel) so switching between the Cloud origin and Mode A loopback local UI (or restarting on a
//! new loopback port) preserves the person's Desk and unsent drafts without putting draft bytes in
//! `person_doc` or exposing them across owner/pairing changes.

use std::sync::mpsc;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::error::DaemonError;
use crate::local::{
    LocalUiStatePayload, LOCAL_UI_STATE_MAX_DESKS, LOCAL_UI_STATE_MAX_DRAFTS,
    LOCAL_UI_STATE_MAX_TOTAL_BYTES,
};

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS local_ui_state (
            owner_scope TEXT PRIMARY KEY,
            revision INTEGER NOT NULL,
            payload_json TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );",
    )?;
    Ok(())
}

/// The key this kernel keeps its owner's desks under. It names the owner alone, as Rooms
/// and texts do: another relay, a sign-out or a new sign-in is still the same person.
pub(crate) fn desks_scope(owner: &str) -> String {
    format!("unpaired:{owner}")
}

/// Hands the desks and drafts of `old` to `new`. A person has one set: their own stays
/// when there are two, and the other goes as on every save, so nobody who signs in later
/// gets it. When accounts of one person are `joined` nothing goes: what their own set does
/// not have is added to it, and the answer counts the drafts and desks beyond the limits.
/// Also finds sets that an earlier version kept under `paired:realm:account:user`.
pub(super) fn enroll_owner_in(
    tx: &rusqlite::Transaction<'_>,
    old: &str,
    new: &str,
    joined: bool,
) -> rusqlite::Result<u64> {
    let mut own = Vec::new();
    let mut handed_over = Vec::new();
    let mut statement =
        tx.prepare("SELECT owner_scope FROM local_ui_state ORDER BY updated_at_ms DESC")?;
    for scope in statement.query_map([], |row| row.get::<_, String>(0))? {
        let scope = scope?;
        let belongs_to = |person: &str| {
            scope == desks_scope(person)
                || (scope.starts_with("paired:") && scope.ends_with(&format!(":{person}")))
        };
        if belongs_to(new) {
            own.push(scope);
        } else if belongs_to(old) {
            handed_over.push(scope);
        }
    }
    let mut found = own.into_iter().chain(handed_over);
    let Some(kept) = found.next() else {
        return Ok(0);
    };
    let others = found.collect::<Vec<_>>();
    let left_out = if joined && !others.is_empty() {
        put_together(tx, &kept, &others)?
    } else {
        0
    };
    for scope in others {
        tx.execute("DELETE FROM local_ui_state WHERE owner_scope = ?1", [scope])?;
    }
    tx.execute(
        "UPDATE local_ui_state SET owner_scope = ?1 WHERE owner_scope = ?2 AND ?1 <> ?2",
        params![desks_scope(new), kept],
    )?;
    Ok(left_out)
}

/// Adds the desks and drafts of `others` to `kept`, whose own win under the same id. The
/// revision goes up, so a page that still shows the old set reads again before it saves.
fn put_together(
    tx: &rusqlite::Transaction<'_>,
    kept: &str,
    others: &[String],
) -> rusqlite::Result<u64> {
    let unreadable =
        |error: serde_json::Error| rusqlite::Error::ToSqlConversionFailure(Box::new(error));
    let read = |scope: &str| -> rusqlite::Result<LocalUiStatePayload> {
        let payload: String = tx.query_row(
            "SELECT payload_json FROM local_ui_state WHERE owner_scope = ?1",
            [scope],
            |row| row.get(0),
        )?;
        serde_json::from_str(&payload).map_err(unreadable)
    };
    let size = |state: &LocalUiStatePayload| serde_json::to_vec(state).map(|bytes| bytes.len());
    let mut state = read(kept)?;
    let mut left_out = 0;
    for scope in others {
        let theirs = read(scope)?;
        for desk in theirs.desks {
            if state.desks.iter().any(|own| own.id == desk.id) {
                continue;
            }
            if state.desks.len() < LOCAL_UI_STATE_MAX_DESKS {
                state.desks.push(desk);
            } else {
                left_out += 1;
            }
        }
        for draft in theirs.drafts {
            if state.drafts.iter().any(|own| *own == draft) {
                continue;
            }
            // Two different texts for one place: only one can be shown there.
            let fits = state.drafts.len() < LOCAL_UI_STATE_MAX_DRAFTS
                && !state
                    .drafts
                    .iter()
                    .any(|own| own.draft_id == draft.draft_id);
            if fits {
                state.drafts.push(draft);
                if size(&state).map_err(unreadable)? <= LOCAL_UI_STATE_MAX_TOTAL_BYTES {
                    continue;
                }
                state.drafts.pop();
            }
            left_out += 1;
        }
    }
    tx.execute(
        "UPDATE local_ui_state SET payload_json = ?1, revision = revision + 1
         WHERE owner_scope = ?2",
        params![serde_json::to_string(&state).map_err(unreadable)?, kept],
    )?;
    Ok(left_out)
}

#[derive(Debug)]
pub(crate) struct LocalUiStateSnapshot {
    pub(crate) revision: u64,
    pub(crate) state: Option<LocalUiStatePayload>,
}

#[derive(Debug)]
pub(crate) enum LocalUiStateSaveError {
    Conflict { current_revision: u64 },
    Storage(String),
}

pub(super) enum LocalUiStateRequest {
    Save {
        owner_scope: String,
        expected_revision: u64,
        payload_json: String,
        updated_at_ms: u64,
        response: mpsc::Sender<Result<u64, LocalUiStateSaveError>>,
    },
}

impl std::fmt::Debug for LocalUiStateRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LocalUiStateRequest(..)")
    }
}

impl DurableKernelStateStore {
    pub(crate) fn read_local_ui_state(
        &self,
        owner_scope: &str,
    ) -> Result<LocalUiStateSnapshot, DaemonError> {
        let connection = self.lock_connection("local_ui_state.read")?;
        let row: Option<(i64, String)> = connection
            .query_row(
                "SELECT revision, payload_json FROM local_ui_state WHERE owner_scope = ?1",
                params![owner_scope],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| state_error(error.to_string()))?;
        let Some((revision_raw, payload_json)) = row else {
            return Ok(LocalUiStateSnapshot {
                revision: 0,
                state: None,
            });
        };
        let revision = u64::try_from(revision_raw).unwrap_or_default();
        let state: LocalUiStatePayload =
            serde_json::from_str(&payload_json).map_err(|error| state_error(error.to_string()))?;
        Ok(LocalUiStateSnapshot {
            revision,
            state: Some(state),
        })
    }

    pub(crate) fn save_local_ui_state(
        &self,
        owner_scope: &str,
        expected_revision: u64,
        payload_json: String,
        updated_at_ms: u64,
    ) -> Result<u64, LocalUiStateSaveError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::LocalUiState(Box::new(
                LocalUiStateRequest::Save {
                    owner_scope: owner_scope.to_owned(),
                    expected_revision,
                    payload_json,
                    updated_at_ms,
                    response,
                },
            )))
            .map_err(|error| LocalUiStateSaveError::Storage(error.to_string()))?;
        super::await_writer_response(receiver)
            .map_err(|error| LocalUiStateSaveError::Storage(error.to_string()))?
    }
}

pub(super) fn execute(connection: &mut Connection, request: LocalUiStateRequest) {
    match request {
        LocalUiStateRequest::Save {
            owner_scope,
            expected_revision,
            payload_json,
            updated_at_ms,
            response,
        } => {
            let outcome = save_in_transaction(
                connection,
                &owner_scope,
                expected_revision,
                &payload_json,
                updated_at_ms,
            );
            let _ = response.send(outcome);
        }
    }
}

fn save_in_transaction(
    connection: &mut Connection,
    owner_scope: &str,
    expected_revision: u64,
    payload_json: &str,
    updated_at_ms: u64,
) -> Result<u64, LocalUiStateSaveError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| LocalUiStateSaveError::Storage(error.to_string()))?;
    let current_raw: Option<i64> = tx
        .query_row(
            "SELECT revision FROM local_ui_state WHERE owner_scope = ?1",
            params![owner_scope],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| LocalUiStateSaveError::Storage(error.to_string()))?;
    let current_revision = current_raw
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0);
    if current_revision != expected_revision {
        return Err(LocalUiStateSaveError::Conflict { current_revision });
    }
    let next_revision = current_revision
        .checked_add(1)
        .ok_or_else(|| LocalUiStateSaveError::Storage("revision overflow".into()))?;
    // Discard any prior owner/pairing scope rows on write so re-pairing never leaves stale bytes.
    tx.execute(
        "DELETE FROM local_ui_state WHERE owner_scope != ?1",
        params![owner_scope],
    )
    .map_err(|error| LocalUiStateSaveError::Storage(error.to_string()))?;
    tx.execute(
        "INSERT INTO local_ui_state (owner_scope, revision, payload_json, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(owner_scope) DO UPDATE SET
            revision = excluded.revision,
            payload_json = excluded.payload_json,
            updated_at_ms = excluded.updated_at_ms",
        params![
            owner_scope,
            i64::try_from(next_revision).map_err(|_| {
                LocalUiStateSaveError::Storage("revision exceeds sqlite i64".into())
            })?,
            payload_json,
            i64::try_from(updated_at_ms).unwrap_or(i64::MAX),
        ],
    )
    .map_err(|error| LocalUiStateSaveError::Storage(error.to_string()))?;
    tx.commit()
        .map_err(|error| LocalUiStateSaveError::Storage(error.to_string()))?;
    Ok(next_revision)
}

fn state_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "durable_state.local_ui_state",
        message,
    }
}
