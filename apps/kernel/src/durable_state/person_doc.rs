//! This kernel's copy of its owner's person document: every entry it holds,
//! each numbered with this kernel's own sequence when it first changed the
//! copy. Clients carry entries between kernels (`SyncPersonDoc`); a client
//! keeps its cursor per kernel, so nothing here names a client. A merge and
//! its answer run in one transaction on the sole writer, so an answer's
//! sequence covers exactly the entries it reports.
use std::collections::BTreeSet;
use std::sync::mpsc;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::error::DaemonError;
use crate::person_doc::{merge, Entry};

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS person_doc_entries (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            stamp TEXT NOT NULL UNIQUE,
            entry_json TEXT NOT NULL
        );",
    )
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
}

pub(super) struct PersonDocMergeRequest {
    after: u64,
    entries: Vec<Entry>,
    response: mpsc::Sender<Result<PersonDocMerged, String>>,
}

impl std::fmt::Debug for PersonDocMergeRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PersonDocMergeRequest(..)")
    }
}

impl DurableKernelStateStore {
    /// Merges `entries` into this copy and answers with its entries after
    /// `after`. Merging an entry already held stores nothing and takes no
    /// sequence.
    pub(crate) fn merge_person_doc(
        &self,
        after: u64,
        entries: Vec<Entry>,
    ) -> Result<PersonDocMerged, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::PersonDoc(Box::new(
                PersonDocMergeRequest {
                    after,
                    entries,
                    response,
                },
            )))?;
        super::await_writer_response(receiver)
            .map_err(|error| state_error(error.to_string()))?
            .map_err(state_error)
    }
}

pub(super) fn execute(connection: &mut Connection, request: PersonDocMergeRequest) {
    let result = (|| {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let merged = merge_and_read(&transaction, request.after, &request.entries)?;
        transaction.commit()?;
        Ok(merged)
    })()
    .map_err(|error: StoreError| error.0);
    let _ = request.response.send(result);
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
