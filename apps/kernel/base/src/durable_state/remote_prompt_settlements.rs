//! A leased turn's ending at its home: recorded in the same writer transaction as the prompt
//! state that removes the exact prompt, and kept until every effect of that ending happened, so
//! a home that stops in between resumes them once (history, task, workflow) after its restart.
//! The turn either ended on the worker, or the worker refused to start it.
use super::DurableKernelStateStore;
use crate::{
    durable_prompt_state::DurablePromptStateEventPayload,
    error::DaemonError,
    session::{DurablePromptPrivateState, PromptQueueItem},
};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

pub const FINISHED_EVENT_KIND: &str = "session.remote_prompt_settlement.finished";

/// What the home needs to finish a leased turn it already removed from its prompt state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePromptSettlement {
    pub session_id: String,
    pub agent_id: String,
    /// The ended prompt: `Completed` like the prompt the receipt took, `Cancelled` if refused.
    pub prompt: PromptQueueItem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    private_state: Option<DurablePromptPrivateState>,
    /// The worker's leased agent the turn ran on; its task's run is projected from it.
    pub leased_agent_id: Option<String>,
    pub provider_run_id: String,
    pub settled_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<crate::provider::ProviderRunTermination>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<crate::provider::TurnOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    #[serde(default)]
    pub kind: RemotePromptEndingKind,
    /// True when the projection path already emitted the assistant message completion and
    /// git-turn snapshot for this ending; finishing the record skips duplicate UI announcements.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ending_shown: bool,
    /// Worker projection sequence that delivered this ending, so restart recovery after a crash
    /// between `durable_state_store` and `operational_history_store` still acknowledges it before
    /// the next turn runs. Absent in records written by older kernels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection_sequence: Option<u64>,
}

/// How the leased turn ended, which decides the effects that follow it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemotePromptEndingKind {
    /// The worker's receipt ended the turn: its task and workflow node end with the outcome.
    #[default]
    TurnEnded,
    /// The worker refused to start the turn (`failure` says why to the person): an error row,
    /// the person's task blocked, and its workflow node failed with `error`.
    DispatchRejected { error: String },
}

impl RemotePromptSettlement {
    #[expect(
        clippy::too_many_arguments,
        reason = "One record of the receipt: its prompt, run, binding and how the run ended"
    )]
    pub fn new(
        session_id: &str,
        agent_id: &str,
        prompt: PromptQueueItem,
        leased_agent_id: Option<String>,
        provider_run_id: &str,
        settled_at_ms: u64,
        termination: Option<crate::provider::ProviderRunTermination>,
        failure: Option<crate::provider::TurnOutcome>,
        diagnostic: Option<String>,
    ) -> Self {
        Self {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            private_state: DurablePromptPrivateState::from_prompt(session_id, &prompt),
            prompt,
            leased_agent_id,
            provider_run_id: provider_run_id.to_string(),
            settled_at_ms,
            termination,
            failure,
            diagnostic,
            kind: RemotePromptEndingKind::TurnEnded,
            ending_shown: false,
            projection_sequence: None,
        }
    }

    /// Marks an ending whose live projection already announced completion to open windows.
    pub fn with_ending_shown(mut self) -> Self {
        self.ending_shown = true;
        self
    }

    /// Records the worker projection sequence that delivered this ending.
    pub fn with_projection_sequence(mut self, sequence: Option<u64>) -> Self {
        self.projection_sequence = sequence;
        self
    }

    /// The worker refused to start `prompt`, which ends as Cancelled with `failure`.
    pub fn dispatch_rejected(
        session_id: &str,
        agent_id: &str,
        prompt: PromptQueueItem,
        leased_agent_id: &str,
        failure: crate::provider::TurnOutcome,
        error: String,
    ) -> Self {
        let provider_run_id = format!("remote-dispatch:{}", prompt.id());
        Self {
            kind: RemotePromptEndingKind::DispatchRejected { error },
            ..Self::new(
                session_id,
                agent_id,
                prompt,
                Some(leased_agent_id.to_string()),
                &provider_run_id,
                crate::session::unix_epoch_ms(),
                None,
                Some(failure),
                None,
            )
        }
    }

    pub fn failed(&self) -> bool {
        self.termination.is_some() || self.failure.is_some()
    }

    fn decode(json: &str) -> rusqlite::Result<Self> {
        let mut settlement: Self = serde_json::from_str(json)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        if let Some(private) = settlement.private_state.as_ref() {
            settlement.prompt.restore_durable_private_state(private);
        }
        Ok(settlement)
    }
}

pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS durable_remote_prompt_settlements (
            session_id TEXT NOT NULL, prompt_id TEXT NOT NULL, settlement_json TEXT NOT NULL,
            PRIMARY KEY (session_id, prompt_id)
        );
        CREATE TRIGGER IF NOT EXISTS durable_remote_prompt_settlements_session_deleted
        AFTER INSERT ON durable_state_events WHEN NEW.kind = 'session.deleted'
        BEGIN DELETE FROM durable_remote_prompt_settlements WHERE session_id = NEW.subject_id; END;",
    )
}

/// The prompt state that removes the exact prompt and its settlement commit together.
pub fn record_prompt_state_in(
    tx: &Transaction<'_>,
    event: &DurablePromptStateEventPayload,
) -> rusqlite::Result<()> {
    let Some(settlement) = event.remote_settlement.as_ref() else {
        return Ok(());
    };
    if settlement.session_id != event.session_id
        || settlement.agent_id != event.agent_id
        || event
            .active_prompt
            .as_ref()
            .is_some_and(|active| active.id() == settlement.prompt.id())
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let json = serde_json::to_string(settlement)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    tx.execute(
        "INSERT INTO durable_remote_prompt_settlements (session_id, prompt_id, settlement_json)
         VALUES (?1, ?2, ?3) ON CONFLICT (session_id, prompt_id) DO NOTHING",
        params![settlement.session_id, settlement.prompt.id(), json],
    )?;
    Ok(())
}

pub fn finish_in(
    tx: &Transaction<'_>,
    session_id: Option<&str>,
    payload_json: &str,
) -> rusqlite::Result<()> {
    let payload: serde_json::Value = serde_json::from_str(payload_json)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    let (Some(session_id), Some(prompt_id)) = (
        session_id,
        payload.get("prompt_id").and_then(serde_json::Value::as_str),
    ) else {
        return Err(rusqlite::Error::InvalidQuery);
    };
    tx.execute(
        "DELETE FROM durable_remote_prompt_settlements WHERE session_id = ?1 AND prompt_id = ?2",
        params![session_id, prompt_id],
    )?;
    Ok(())
}

impl DurableKernelStateStore {
    /// Whether the home committed the ending of `prompt_id` and has not finished it yet; an
    /// unreadable store counts as not committed.
    pub fn remote_prompt_ending_pending(&self, session_id: &str, prompt_id: &str) -> bool {
        self.pending_remote_prompt_settlement(session_id, prompt_id)
            .is_ok_and(|pending| pending.is_some())
    }

    /// The ending of `prompt_id` the home committed and has not finished yet.
    pub fn pending_remote_prompt_settlement(
        &self,
        session_id: &str,
        prompt_id: &str,
    ) -> Result<Option<RemotePromptSettlement>, DaemonError> {
        self.lock_connection("durable_state.remote_prompt_settlements")?
            .query_row(
                "SELECT settlement_json FROM durable_remote_prompt_settlements
                 WHERE session_id = ?1 AND prompt_id = ?2",
                params![session_id, prompt_id],
                |row| RemotePromptSettlement::decode(&row.get::<_, String>(0)?),
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn pending_remote_prompt_settlements(
        &self,
    ) -> Result<Vec<RemotePromptSettlement>, DaemonError> {
        self.pending_remote_prompt_settlements_with_mode(false)
    }

    pub fn pending_remote_prompt_settlements_resilient(
        &self,
    ) -> Result<Vec<RemotePromptSettlement>, DaemonError> {
        self.pending_remote_prompt_settlements_with_mode(true)
    }

    fn pending_remote_prompt_settlements_with_mode(
        &self,
        resilient: bool,
    ) -> Result<Vec<RemotePromptSettlement>, DaemonError> {
        let connection = self.lock_connection("durable_state.remote_prompt_settlements")?;
        let mut statement = connection
            .prepare("SELECT session_id, settlement_json FROM durable_remote_prompt_settlements")
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage_error)?;
        let mut restored = Vec::new();
        for row in rows {
            let (session_id, encoded) = row.map_err(storage_error)?;
            match RemotePromptSettlement::decode(&encoded) {
                Ok(settlement) => restored.push(settlement),
                Err(_) if resilient => {
                    self.startup_set_aside().record(
                        "durable_remote_prompt_settlements",
                        "remote_prompt_settlement",
                        Some(&session_id),
                        false,
                        false,
                        false,
                    );
                }
                Err(error) => return Err(storage_error(error)),
            }
        }
        Ok(restored)
    }

    /// Every effect of the ending happened: the record goes.
    pub fn finish_remote_prompt_settlement(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<(), DaemonError> {
        self.append_event(
            FINISHED_EVENT_KIND,
            Some(settlement.session_id.clone()),
            serde_json::json!({
                "agent_id": settlement.agent_id,
                "prompt_id": settlement.prompt.id(),
            }),
        )?;
        Ok(())
    }
}

fn storage_error(error: rusqlite::Error) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "durable_state.remote_prompt_settlements",
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{PromptQueueItem, PromptStatus};

    #[test]
    fn v013_settlement_json_without_projection_sequence_decodes_cleanly() {
        let prompt = PromptQueueItem::new(
            "prompt-legacy-1",
            "att-1",
            "agent-1",
            "legacy prompt",
            PromptStatus::Completed,
        );
        let mut value = serde_json::to_value(RemotePromptSettlement::new(
            "session-1",
            "agent-1",
            prompt,
            Some("leased-1".into()),
            "run-1",
            1_700_000_000_000,
            None,
            None,
            None,
        ))
        .expect("settlement should serialize");
        let obj = value.as_object_mut().expect("settlement JSON object");
        obj.remove("projection_sequence");
        obj.remove("ending_shown");
        assert!(!obj.contains_key("projection_sequence"));
        let decoded = RemotePromptSettlement::decode(&value.to_string())
            .expect("v0.1.3/main settlement without projection_sequence must decode");
        assert_eq!(decoded.session_id, "session-1");
        assert_eq!(decoded.prompt.id(), "prompt-legacy-1");
        assert_eq!(decoded.projection_sequence, None);
        assert!(!decoded.ending_shown);
    }
}
