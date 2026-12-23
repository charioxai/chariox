//! The stored instructions of each agent (row 1710), beside the agent records: a room list or a
//! turn's agent update never carries the text.
use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::agent::AgentInstructions;
use crate::error::DaemonError;
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::mpsc;

const OPERATION: &str = "durable_state.agent_instructions";

#[derive(Debug)]
pub(super) struct AgentInstructionsRequest {
    session_id: String,
    agent_id: String,
    instructions: AgentInstructions,
    response: mpsc::Sender<Result<(), DaemonError>>,
}

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_instructions (
            agent_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            instructions_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS agent_instructions_session
            ON agent_instructions (session_id);
        CREATE TRIGGER IF NOT EXISTS agent_instructions_agent_deleted
        AFTER INSERT ON durable_state_events WHEN NEW.kind = 'agent.deleted'
        BEGIN
            DELETE FROM agent_instructions
            WHERE agent_id IN (NEW.subject_id, json_extract(NEW.payload_json, '$.agent.id'));
        END;
        CREATE TRIGGER IF NOT EXISTS agent_instructions_session_deleted
        AFTER INSERT ON durable_state_events WHEN NEW.kind = 'session.deleted'
        BEGIN
            DELETE FROM agent_instructions WHERE session_id = NEW.subject_id;
        END;",
    )
}

pub(super) fn execute(connection: &mut Connection, request: AgentInstructionsRequest) {
    let outcome = serde_json::to_string(&request.instructions)
        .map_err(failed)
        .and_then(|json| {
            connection
                .execute(
                    "INSERT INTO agent_instructions (agent_id, session_id, instructions_json)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(agent_id) DO UPDATE SET
                        session_id = excluded.session_id,
                        instructions_json = excluded.instructions_json",
                    params![request.agent_id, request.session_id, json],
                )
                .map(|_| ())
                .map_err(failed)
        });
    let _ = request.response.send(outcome);
}

fn failed(error: impl std::fmt::Display) -> DaemonError {
    DaemonError::LocalTransport {
        operation: OPERATION,
        message: error.to_string(),
    }
}

impl DurableKernelStateStore {
    pub(crate) fn set_agent_instructions(
        &self,
        session_id: &str,
        agent_id: &str,
        instructions: AgentInstructions,
    ) -> Result<(), DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AgentInstructions(Box::new(
                AgentInstructionsRequest {
                    session_id: session_id.to_string(),
                    agent_id: agent_id.to_string(),
                    instructions,
                    response,
                },
            )))?;
        super::await_writer_response(receiver).map_err(failed)?
    }

    pub(crate) fn agent_instructions(
        &self,
        agent_id: &str,
    ) -> Result<Option<AgentInstructions>, DaemonError> {
        let connection = self.lock_connection(OPERATION)?;
        let stored = connection
            .prepare_cached("SELECT instructions_json FROM agent_instructions WHERE agent_id = ?1")
            .and_then(|mut statement| {
                statement
                    .query_row(params![agent_id], |row| row.get::<_, String>(0))
                    .optional()
            })
            .map_err(failed)?;
        stored
            .map(|json| serde_json::from_str(&json).map_err(failed))
            .transpose()
    }
}
