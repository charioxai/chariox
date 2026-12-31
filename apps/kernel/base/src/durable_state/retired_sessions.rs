//! Ended session records remain durable without occupying runtime stores.
mod migration;
pub use migration::commit_backfill;

use super::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::session::{RuntimeSession, SessionStatus};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

/// The `session.ended` reason of a Room a project archive ended; only those Rooms reopen on the project's restore.
pub const PROJECT_ARCHIVE_END_REASON: &str = "runtime_archive_project";

pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch("CREATE TABLE IF NOT EXISTS retired_sessions (
        owner_id TEXT NOT NULL, session_id TEXT NOT NULL, project_id TEXT NOT NULL,
        payload TEXT NOT NULL, PRIMARY KEY(owner_id, session_id)
    ); CREATE INDEX IF NOT EXISTS retired_sessions_project ON retired_sessions(owner_id, project_id);
    CREATE TABLE IF NOT EXISTS project_archive_ended_sessions (
        owner_id TEXT NOT NULL, session_id TEXT NOT NULL, PRIMARY KEY(owner_id, session_id)
    );")
}

pub fn apply_event(
    transaction: &Transaction<'_>,
    kind: &str,
    payload: &str,
) -> rusqlite::Result<()> {
    if kind == "session.ended" {
        transaction.execute("INSERT INTO retired_sessions(owner_id,session_id,project_id,payload)
            SELECT json_extract(?1,'$.session.host_daemon_id'), json_extract(?1,'$.session.id'),
                   json_extract(?1,'$.session.project_id'), json_extract(?1,'$.session')
            WHERE json_type(?1,'$.session.host_daemon_id')='text'
              AND json_type(?1,'$.session.project_id')='text'
            ON CONFLICT(owner_id,session_id) DO UPDATE SET project_id=excluded.project_id,payload=excluded.payload", [payload])?;
    } else if kind == "session.deleted" || kind == "session.updated" || kind == "session.created" {
        transaction.execute(
            "DELETE FROM retired_sessions
            WHERE owner_id=json_extract(?1,'$.session.host_daemon_id')
              AND session_id=json_extract(?1,'$.session.id')",
            [payload],
        )?;
    } else {
        return Ok(());
    }
    // Marked in the archive's own end write, spent by the Room's next lifecycle event.
    transaction.execute(
        "DELETE FROM project_archive_ended_sessions
        WHERE owner_id=json_extract(?1,'$.session.host_daemon_id')
          AND session_id=json_extract(?1,'$.session.id')",
        [payload],
    )?;
    transaction.execute(
        "INSERT INTO project_archive_ended_sessions(owner_id,session_id)
        SELECT owner_id, session_id FROM retired_sessions
        WHERE owner_id=json_extract(?1,'$.session.host_daemon_id')
          AND session_id=json_extract(?1,'$.session.id')
          AND json_extract(?1,'$.reason')=?2",
        params![payload, PROJECT_ARCHIVE_END_REASON],
    )?;
    if kind == "session.ended" {
        let ended: Option<(String, String)> = transaction
            .query_row(
                "SELECT owner_id, session_id FROM retired_sessions
                WHERE owner_id=json_extract(?1,'$.session.host_daemon_id')
                  AND session_id=json_extract(?1,'$.session.id')",
                [payload],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((owner, session)) = ended {
            super::ended_room_runs::settle_in(transaction, &owner, &session)?;
        }
    }
    Ok(())
}

fn decode(payload: String) -> Result<RuntimeSession, DaemonError> {
    let session: RuntimeSession =
        serde_json::from_str(&payload).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.read_retired_session",
            message: format!("ended session record is invalid: {error}"),
        })?;
    if session.status() != SessionStatus::Ended {
        return Err(DaemonError::LocalTransport {
            operation: "durable_state.read_retired_session",
            message: "ended session record has a live status".into(),
        });
    }
    Ok(session)
}

impl DurableKernelStateStore {
    pub fn retired_session(
        &self,
        owner: &str,
        id: &str,
    ) -> Result<Option<RuntimeSession>, DaemonError> {
        let payload: Option<String> = self
            .lock_connection("durable_state.read_retired_session")?
            .query_row(
                "SELECT payload FROM retired_sessions WHERE owner_id=?1 AND session_id=?2",
                params![owner, id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.read_retired_session",
                message: error.to_string(),
            })?;
        payload.map(decode).transpose()
    }

    pub fn retired_project_sessions(
        &self,
        owner: &str,
        project: &str,
    ) -> Result<Vec<RuntimeSession>, DaemonError> {
        let connection = self.lock_connection("durable_state.read_retired_project_sessions")?;
        let read_error = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.read_retired_project_sessions",
            message: error.to_string(),
        };
        let mut query = connection.prepare("SELECT payload FROM retired_sessions WHERE owner_id=?1 AND project_id=?2 ORDER BY session_id").map_err(read_error)?;
        let rows = query
            .query_map(params![owner, project], |row| row.get::<_, String>(0))
            .map_err(read_error)?;
        rows.map(|row| decode(row.map_err(read_error)?)).collect()
    }

    pub fn project_archive_ended_sessions(
        &self,
        owner: &str,
        project: &str,
    ) -> Result<Vec<RuntimeSession>, DaemonError> {
        let connection =
            self.lock_connection("durable_state.read_project_archive_ended_sessions")?;
        let read_error = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.read_project_archive_ended_sessions",
            message: error.to_string(),
        };
        let mut query = connection
            .prepare(
                "SELECT retired.payload FROM retired_sessions retired
                JOIN project_archive_ended_sessions marked USING(owner_id, session_id)
                WHERE retired.owner_id=?1 AND retired.project_id=?2 ORDER BY retired.session_id",
            )
            .map_err(read_error)?;
        let rows = query
            .query_map(params![owner, project], |row| row.get::<_, String>(0))
            .map_err(read_error)?;
        rows.map(|row| decode(row.map_err(read_error)?)).collect()
    }

    pub fn retired_sessions(&self, owner: &str) -> Result<Vec<RuntimeSession>, DaemonError> {
        let connection = self.lock_connection("durable_state.read_retired_sessions")?;
        let read_error = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.read_retired_sessions",
            message: error.to_string(),
        };
        let mut query = connection
            .prepare("SELECT payload FROM retired_sessions WHERE owner_id=?1 ORDER BY session_id")
            .map_err(read_error)?;
        let rows = query
            .query_map(params![owner], |row| row.get::<_, String>(0))
            .map_err(read_error)?;
        rows.map(|row| decode(row.map_err(read_error)?)).collect()
    }
}

impl DurableKernelStateStore {
    pub fn retired_project_has_visible_session(
        &self,
        owner: &str,
        project: &str,
    ) -> Result<bool, DaemonError> {
        self.lock_connection("durable_state.read_retired_project_membership")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM retired_sessions
                WHERE owner_id=?1 AND project_id=?2
                  AND (NOT json_valid(payload) OR COALESCE(json_extract(payload,'$.hidden'),0)=0))",
                params![owner, project],
                |row| row.get(0),
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.read_retired_project_membership",
                message: error.to_string(),
            })
    }
}
