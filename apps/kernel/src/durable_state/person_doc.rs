//! This kernel's copy of its owner's person document: every entry it holds,
//! each numbered with this kernel's own sequence when it first changed the
//! copy. Clients carry entries between kernels (`SyncPersonDoc`); a client
//! keeps its cursor per kernel, so nothing here names a client. A merge and
//! its answer run in one transaction on the sole writer, so an answer's
//! sequence covers exactly the entries it reports.
//!
//! This copy also writes entries of its own, for the owner's agents
//! (`chariox.appearance_*`): it stamps them with its replica id, made once
//! when the store is first opened, and keeps each agent's last change so the
//! agent can undo it after a restart.
use std::collections::BTreeSet;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

#[cfg(test)]
static MERGE_TX_COUNT: AtomicUsize = AtomicUsize::new(0);

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::error::DaemonError;
use crate::person_doc::{merge, resolve, Entry};

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS person_doc_entries (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            stamp TEXT NOT NULL UNIQUE,
            entry_json TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS person_doc_replica (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            replica TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS person_doc_agent_changes (
            agent_id TEXT PRIMARY KEY,
            change_json TEXT NOT NULL
        );",
    )?;
    // Random, so it names no machine; kept, so this copy's stamps never collide with its own earlier ones.
    connection.execute(
        "INSERT OR IGNORE INTO person_doc_replica (id, replica) VALUES (1, ?1)",
        params![format!("{:016x}", rand::random::<u64>())],
    )?;
    Ok(())
}

/// What one merge stored and what the caller had not seen.
#[derive(Debug)]
pub(crate) struct PersonDocMerged {
    /// Entries that changed this copy, each under a new sequence.
    pub(crate) stored: usize,
    /// The entries after the caller's cursor, less the ones it brought, in sequence order.
    pub(crate) unseen: Vec<Entry>,
    /// The newest sequence of this copy; 0 while it holds nothing.
    pub(crate) sequence: u64,
    /// The sha256 of every file this copy's live entries refer to, after the merge.
    pub(crate) referenced: BTreeSet<String>,
}

/// What an agent's appearance tool needs of this copy before it writes.
#[derive(Debug)]
pub(crate) struct PersonDocAgentView {
    /// Every entry this copy holds, in sequence order.
    pub(crate) entries: Vec<Entry>,
    /// This copy's replica id, for the stamps of the entries it writes.
    pub(crate) replica: String,
    /// The agent's last change as it was recorded, if it made one.
    pub(crate) last_change: Option<String>,
}

/// An agent's change: kept as its last change (`Some`), or its record dropped (`None`, after an undo).
#[derive(Debug)]
pub(crate) struct AgentChange {
    pub(crate) agent_id: String,
    pub(crate) record: Option<String>,
}

pub(super) enum PersonDocRequest {
    Merge {
        after: u64,
        entries: Vec<Entry>,
        agent_change: Option<AgentChange>,
        response: mpsc::Sender<Result<PersonDocMerged, String>>,
    },
    AgentView {
        agent_id: String,
        response: mpsc::Sender<Result<PersonDocAgentView, String>>,
    },
    Referenced {
        response: mpsc::Sender<Result<BTreeSet<String>, String>>,
    },
}

impl std::fmt::Debug for PersonDocRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PersonDocRequest(..)")
    }
}

impl DurableKernelStateStore {
    /// Reads the newest person-document sequence without acquiring the durable
    /// writer or deserializing entries (used by `kernel_resource_feed`'s
    /// `person_doc` watch).
    pub(crate) fn person_doc_sequence(&self) -> Result<u64, DaemonError> {
        let connection = self.lock_connection("person_doc.sequence")?;
        let sequence: i64 = connection
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) FROM person_doc_entries",
                [],
                |row| row.get(0),
            )
            .map_err(|error| state_error(error.to_string()))?;
        Ok(u64::try_from(sequence).unwrap_or_default())
    }

    #[cfg(test)]
    pub(crate) fn person_doc_merge_tx_count() -> usize {
        MERGE_TX_COUNT.load(Ordering::Relaxed)
    }

    /// Merges `entries` into this copy and answers with its entries after
    /// `after`. Merging an entry already held stores nothing and takes no
    /// sequence.
    pub(crate) fn merge_person_doc(
        &self,
        after: u64,
        entries: Vec<Entry>,
        agent_change: Option<AgentChange>,
    ) -> Result<PersonDocMerged, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::PersonDoc(Box::new(
                PersonDocRequest::Merge {
                    after,
                    entries,
                    agent_change,
                    response,
                },
            )))?;
        super::await_writer_response(receiver)
            .map_err(|error| state_error(error.to_string()))?
            .map_err(state_error)
    }

    pub(crate) fn person_doc_agent_view(
        &self,
        agent_id: &str,
    ) -> Result<PersonDocAgentView, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::PersonDoc(Box::new(
                PersonDocRequest::AgentView {
                    agent_id: agent_id.to_owned(),
                    response,
                },
            )))?;
        super::await_writer_response(receiver)
            .map_err(|error| state_error(error.to_string()))?
            .map_err(state_error)
    }
}

impl DurableKernelStateStore {
    /// The sha256 of every file this copy's live entries refer to: the files the asset sweep keeps.
    pub(crate) fn person_doc_referenced_assets(&self) -> Result<BTreeSet<String>, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::PersonDoc(Box::new(
                PersonDocRequest::Referenced { response },
            )))?;
        super::await_writer_response(receiver)
            .map_err(|error| state_error(error.to_string()))?
            .map_err(state_error)
    }
}

pub(super) fn execute(connection: &mut Connection, request: PersonDocRequest) {
    match request {
        PersonDocRequest::Merge {
            after,
            entries,
            agent_change,
            response,
        } => {
            #[cfg(test)]
            MERGE_TX_COUNT.fetch_add(1, Ordering::Relaxed);
            let result = (|| {
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let merged = merge_and_read(&transaction, after, &entries)?;
                if let Some(change) = agent_change {
                    record_agent_change(&transaction, &change)?;
                }
                transaction.commit()?;
                Ok(merged)
            })()
            .map_err(|error: StoreError| error.0);
            let _ = response.send(result);
        }
        PersonDocRequest::AgentView { agent_id, response } => {
            let result = agent_view(connection, &agent_id).map_err(|error| error.0);
            let _ = response.send(result);
        }
        PersonDocRequest::Referenced { response } => {
            let result = referenced(connection).map_err(|error| error.0);
            let _ = response.send(result);
        }
    }
}

fn record_agent_change(
    transaction: &Transaction<'_>,
    change: &AgentChange,
) -> Result<(), StoreError> {
    match &change.record {
        Some(record) => transaction.execute(
            "INSERT INTO person_doc_agent_changes (agent_id, change_json) VALUES (?1, ?2)
             ON CONFLICT(agent_id) DO UPDATE SET change_json = excluded.change_json",
            params![change.agent_id, record],
        )?,
        None => transaction.execute(
            "DELETE FROM person_doc_agent_changes WHERE agent_id = ?1",
            params![change.agent_id],
        )?,
    };
    Ok(())
}

/// Every entry this copy holds, in sequence order.
fn held_entries(connection: &Connection) -> Result<Vec<Entry>, StoreError> {
    let mut statement =
        connection.prepare("SELECT entry_json FROM person_doc_entries ORDER BY sequence")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(held_entry(&row?)?);
    }
    Ok(entries)
}

fn referenced(connection: &Connection) -> Result<BTreeSet<String>, StoreError> {
    Ok(resolve(&held_entries(connection)?).asset_hashes())
}

fn agent_view(connection: &Connection, agent_id: &str) -> Result<PersonDocAgentView, StoreError> {
    let entries = held_entries(connection)?;
    let replica = connection.query_row(
        "SELECT replica FROM person_doc_replica WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let last_change = connection
        .query_row(
            "SELECT change_json FROM person_doc_agent_changes WHERE agent_id = ?1",
            params![agent_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(PersonDocAgentView {
        entries,
        replica,
        last_change,
    })
}

struct StoreError(String);

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self(error.to_string())
    }
}

fn merge_and_read(
    transaction: &Transaction<'_>,
    after: u64,
    entries: &[Entry],
) -> Result<PersonDocMerged, StoreError> {
    let mut brought = BTreeSet::new();
    let mut stored = 0;
    // The engine settles two entries of one stamp within the request first.
    for entry in merge(entries, &[]) {
        let stamp = entry.stamp().canonical_json();
        let canonical = entry.canonical_json();
        let held: Option<String> = transaction
            .query_row(
                "SELECT entry_json FROM person_doc_entries WHERE stamp = ?1",
                params![stamp],
                |row| row.get(0),
            )
            .optional()?;
        // As the engine's merge: of two entries with one stamp, every copy keeps the greater canonical form.
        if held.as_ref().is_none_or(|held| *held < canonical) {
            transaction.execute(
                "DELETE FROM person_doc_entries WHERE stamp = ?1",
                params![stamp],
            )?;
            transaction.execute(
                "INSERT INTO person_doc_entries (stamp, entry_json) VALUES (?1, ?2)",
                params![stamp, canonical],
            )?;
            stored += 1;
        }
        brought.insert(canonical);
    }
    let after = i64::try_from(after).unwrap_or(i64::MAX);
    let mut statement = transaction.prepare(
        "SELECT entry_json FROM person_doc_entries WHERE sequence > ?1 ORDER BY sequence",
    )?;
    let rows = statement.query_map(params![after], |row| row.get::<_, String>(0))?;
    let mut unseen = Vec::new();
    for row in rows {
        let canonical = row?;
        if brought.contains(&canonical) {
            continue;
        }
        unseen.push(held_entry(&canonical)?);
    }
    let sequence: i64 = transaction.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM person_doc_entries",
        [],
        |row| row.get(0),
    )?;
    Ok(PersonDocMerged {
        stored,
        unseen,
        sequence: u64::try_from(sequence).unwrap_or_default(),
        referenced: referenced(transaction)?,
    })
}

/// A stored entry passed the engine's check when it came in; one that no longer
/// does is damaged state, not a client's mistake.
fn held_entry(canonical: &str) -> Result<Entry, StoreError> {
    let value: serde_json::Value = serde_json::from_str(canonical).map_err(|error| {
        StoreError(format!(
            "a stored person document entry is not JSON: {error}"
        ))
    })?;
    Entry::parse(&value).map_err(|refusal| StoreError(format!("a stored {refusal}")))
}

fn state_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "person_doc.durable_state",
        message: format!(
            "the person document store failed ({message}); repair kernel durable state before retrying"
        ),
    }
}
