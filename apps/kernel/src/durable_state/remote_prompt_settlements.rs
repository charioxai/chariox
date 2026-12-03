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

pub(super) const FINISHED_EVENT_KIND: &str = "session.remote_prompt_settlement.finished";

/// What the home needs to finish a leased turn it already removed from its prompt state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RemotePromptSettlement {
    pub(crate) session_id: String,
    pub(crate) agent_id: String,
    /// The ended prompt: `Completed` like the prompt the receipt took, `Cancelled` if refused.
    pub(crate) prompt: PromptQueueItem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    private_state: Option<DurablePromptPrivateState>,
    /// The worker's leased agent the turn ran on; its task's run is projected from it.
    pub(crate) leased_agent_id: Option<String>,
    pub(crate) provider_run_id: String,
    pub(crate) settled_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) termination: Option<crate::provider::ProviderRunTermination>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failure: Option<crate::provider::TurnOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) diagnostic: Option<String>,
    #[serde(default)]
    pub(crate) kind: RemotePromptEndingKind,
    /// The worker run the agent's binding held when the ending committed: finishing the ending
    /// clears it, unless a later turn bound its own run since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) bound_worker_run: Option<String>,
}

/// How the leased turn ended, which decides the effects that follow it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RemotePromptEndingKind {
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
    pub(crate) fn new(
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
            bound_worker_run: None,
        }
    }

    /// The worker refused to start `prompt`, which ends as Cancelled with `failure`.
    pub(crate) fn dispatch_rejected(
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

    pub(crate) fn failed(&self) -> bool {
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

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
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
pub(super) fn record_prompt_state_in(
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

pub(super) fn finish_in(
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
    pub(crate) fn remote_prompt_ending_pending(&self, session_id: &str, prompt_id: &str) -> bool {
        self.pending_remote_prompt_settlement(session_id, prompt_id)
            .is_ok_and(|pending| pending.is_some())
    }

    /// The ending of `prompt_id` the home committed and has not finished yet.
    pub(crate) fn pending_remote_prompt_settlement(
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

    pub(crate) fn pending_remote_prompt_settlements(
        &self,
    ) -> Result<Vec<RemotePromptSettlement>, DaemonError> {
        let connection = self.lock_connection("durable_state.remote_prompt_settlements")?;
        let mut statement = connection
            .prepare("SELECT settlement_json FROM durable_remote_prompt_settlements")
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                RemotePromptSettlement::decode(&row.get::<_, String>(0)?)
            })
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage_error)
    }

    /// Every effect of the ending happened: the record goes.
    pub(crate) fn finish_remote_prompt_settlement(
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
