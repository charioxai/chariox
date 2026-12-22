//! This machine's full copy of the person's contacts, and what it last agreed on with the machine's own address
//! book. Every change is one transaction on the sole writer: the contacts and the agreement with the address book
//! are stored together or not at all, so a stop in the middle leaves neither half. A record is written and read as
//! text in one place each (`write_record`, `read_record`).
//!
//! Contact data is the person's: an error here names a contact by its id and never quotes a record.
use std::sync::mpsc;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::error::DaemonError;
use crate::person_contacts::{ContactRecord, Details};
use crate::person_doc::{next, observe, Stamp};

/// So long after a contact was deleted its details stay stored.
const KEEP_DELETED_MS: u64 = 30 * 24 * 60 * 60 * 1000;

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS person_contacts (
            id TEXT PRIMARY KEY,
            sequence INTEGER NOT NULL UNIQUE,
            record_json TEXT NOT NULL,
            deleted_ms INTEGER
        );
        CREATE INDEX IF NOT EXISTS person_contacts_deleted ON person_contacts (deleted_ms)
            WHERE deleted_ms IS NOT NULL;
        CREATE TABLE IF NOT EXISTS person_contacts_clock (
            only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
            replica TEXT NOT NULL,
            ms INTEGER NOT NULL,
            n INTEGER NOT NULL,
            sequence INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS person_contacts_book_cards (
            uid TEXT PRIMARY KEY,
            contact_id TEXT NOT NULL UNIQUE,
            card TEXT NOT NULL,
            photo TEXT
        );
        CREATE TABLE IF NOT EXISTS person_contacts_exchange (
            only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
            copy TEXT NOT NULL,
            since_ms INTEGER NOT NULL,
            ended INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS person_contacts_read (
            kernel TEXT PRIMARY KEY,
            store TEXT NOT NULL,
            sequence INTEGER NOT NULL
        );",
    )?;
    // Random, so it names no machine; kept, so this copy's stamps never collide with its own earlier ones.
    connection.execute(
        "INSERT OR IGNORE INTO person_contacts_clock (only_row, replica, ms, n, sequence) VALUES (1, ?1, 0, 0, 0)",
        params![format!("{:016x}", rand::random::<u64>())],
    )?;
    Ok(())
}

/// One change to this copy. Several given together are stored together.
pub(crate) enum ContactChange {
    Create {
        id: String,
        details: Details,
    },
    /// What a writer changed of a contact: as it saw the contact, and as it wants it.
    Write {
        id: String,
        was: Details,
        now: Details,
    },
    Delete {
        id: String,
    },
    /// Another machine's copy of a contact.
    Merge(ContactRecord),
    /// All of another machine's contacts up to `read` are here.
    ReadFrom {
        kernel: String,
        read: ReadUpTo,
    },
    /// The address book holds the contact as this card.
    AgreeOnCard(BookCard),
    /// The address book no longer holds a card under this uid.
    ForgetCard {
        uid: String,
    },
    /// The address book was taken over: from now on both sides exchange their changes.
    BeginExchange(BookExchange),
    /// The address book is by itself again, and stays so until the person says otherwise. The contacts here stay.
    /// The address book is by itself again. The cards say which contact each belongs to, for a later take-over.
    EndExchange(Vec<BookCard>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BookExchange {
    /// Where the copy of the address book is that was made before the take-over.
    pub(crate) copy: String,
    pub(crate) since_ms: u64,
    /// The person put the address book back.
    pub(crate) ended: bool,
}

/// A contact's card in the machine's own address book, as it was when both last held the same.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BookCard {
    /// The address book's id of the card.
    pub(crate) uid: String,
    pub(crate) contact_id: String,
    pub(crate) card: String,
    /// The sha256 of the card's photo.
    pub(crate) photo: Option<String>,
}

/// How far a store was read: every change up to `sequence` of the store of that name.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadUpTo {
    /// The name the store has given itself; a new store of the same machine has another one.
    pub store: String,
    pub sequence: u64,
}

/// Contacts that changed after a place in this store, in the order of their changes.
pub(crate) struct ContactPage {
    pub(crate) records: Vec<ContactRecord>,
    pub(crate) read: ReadUpTo,
    pub(crate) more: bool,
}

/// Every contact of this copy, deleted ones too.
pub(crate) struct StoredContacts {
    pub(crate) records: Vec<ContactRecord>,
    pub(crate) sequence: u64,
}

pub(super) enum PersonContactsRequest {
    Apply {
        changes: Vec<ContactChange>,
        now_ms: u64,
        response: mpsc::Sender<Result<Vec<ContactRecord>, String>>,
    },
}

impl std::fmt::Debug for PersonContactsRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PersonContactsRequest(..)")
    }
}

impl DurableKernelStateStore {
    /// Stores all of `changes` or none, in their order, and answers with the contacts that changed. With them go
    /// the details of contacts deleted long ago.
    pub(crate) fn change_person_contacts(
        &self,
        changes: Vec<ContactChange>,
        now_ms: u64,
    ) -> Result<Vec<ContactRecord>, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::PersonContacts(Box::new(
                PersonContactsRequest::Apply {
                    changes,
                    now_ms,
                    response,
                },
            )))?;
        super::await_writer_response(receiver)
            .map_err(|error| state_error(error.to_string()))?
            .map_err(state_error)
    }

    pub(crate) fn person_contacts(&self) -> Result<StoredContacts, DaemonError> {
        let connection = self.lock_connection("person_contacts.read")?;
        let read = || -> Result<StoredContacts, StoreError> {
            // One transaction, so the sequence belongs to these records.
            let transaction = connection.unchecked_transaction()?;
            let sequence: i64 =
                transaction.query_row("SELECT sequence FROM person_contacts_clock", [], |row| {
                    row.get(0)
                })?;
            let mut statement =
                transaction.prepare("SELECT id, record_json FROM person_contacts ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut records = Vec::new();
            for row in rows {
                let (id, text) = row?;
                records.push(read_record(&id, &text)?);
            }
            Ok(StoredContacts {
                records,
                sequence: u64::try_from(sequence).unwrap_or_default(),
            })
        };
        read().map_err(|error| state_error(error.0))
    }

    /// The contacts that changed after `after`; all of them when `after` is of another store. A page ends at
    /// `most` characters or with the last change.
    pub(crate) fn person_contacts_after(
        &self,
        after: Option<&ReadUpTo>,
        most: usize,
    ) -> Result<ContactPage, DaemonError> {
        let connection = self.lock_connection("person_contacts.read_after")?;
        let read = || -> Result<ContactPage, StoreError> {
            let transaction = connection.unchecked_transaction()?;
            let now = here(&transaction)?;
            // Beyond the last change is only a store that was put back to an earlier state.
            let from = after
                .filter(|after| after.store == now.store && after.sequence <= now.sequence)
                .map_or(0, |after| after.sequence);
            let mut statement = transaction.prepare(
                "SELECT id, sequence, record_json FROM person_contacts WHERE sequence > ?1 ORDER BY sequence",
            )?;
            let mut rows = statement.query(params![whole(from)])?;
            let (mut records, mut length, mut last) = (Vec::new(), 0, from);
            while let Some(row) = rows.next()? {
                let (id, sequence, text): (String, i64, String) =
                    (row.get(0)?, row.get(1)?, row.get(2)?);
                length += text.len();
                if length > most && !records.is_empty() {
                    let read = ReadUpTo {
                        sequence: last,
                        ..now
                    };
                    return Ok(ContactPage {
                        records,
                        read,
                        more: true,
                    });
                }
                records.push(read_record(&id, &text)?);
                last = u64::try_from(sequence).unwrap_or_default();
            }
            Ok(ContactPage {
                records,
                read: now,
                more: false,
            })
        };
        read().map_err(|error| state_error(error.0))
    }

    /// This store's name and its last change.
    pub(crate) fn person_contacts_here(&self) -> Result<ReadUpTo, DaemonError> {
        here(&*self.lock_connection("person_contacts.read_here")?)
            .map_err(|error| state_error(error.to_string()))
    }

    /// How far `kernel`'s contacts were read; `None` before the first time.
    pub(crate) fn person_contacts_read_from(
        &self,
        kernel: &str,
    ) -> Result<Option<ReadUpTo>, DaemonError> {
        self.lock_connection("person_contacts.read_from")?
            .query_row(
                "SELECT store, sequence FROM person_contacts_read WHERE kernel = ?1",
                params![kernel],
                read_up_to,
            )
            .optional()
            .map_err(|error| state_error(error.to_string()))
    }

    /// `None` before the address book was first taken over.
    pub(crate) fn person_contacts_exchange(&self) -> Result<Option<BookExchange>, DaemonError> {
        self.lock_connection("person_contacts.read_exchange")?
            .query_row(
                "SELECT copy, since_ms, ended FROM person_contacts_exchange",
                [],
                |row| {
                    Ok(BookExchange {
                        copy: row.get(0)?,
                        since_ms: u64::try_from(row.get::<_, i64>(1)?).unwrap_or_default(),
                        ended: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(|error| state_error(error.to_string()))
    }

    pub(crate) fn person_contacts_book_cards(&self) -> Result<Vec<BookCard>, DaemonError> {
        let connection = self.lock_connection("person_contacts.read_book_cards")?;
        let read = || -> rusqlite::Result<Vec<BookCard>> {
            connection
                .prepare(
                    "SELECT uid, contact_id, card, photo FROM person_contacts_book_cards ORDER BY uid",
                )?
                .query_map([], |row| {
                    Ok(BookCard {
                        uid: row.get(0)?,
                        contact_id: row.get(1)?,
                        card: row.get(2)?,
                        photo: row.get(3)?,
                    })
                })?
                .collect()
        };
        read().map_err(|error| state_error(error.to_string()))
    }
}

pub(super) fn execute(connection: &mut Connection, request: PersonContactsRequest) {
    match request {
        PersonContactsRequest::Apply {
            changes,
            now_ms,
            response,
        } => {
            let result = (|| {
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let mut writing = Writing::begin(&transaction, now_ms)?;
                let mut changed = Vec::new();
                for change in changes {
                    changed.extend(writing.apply(change)?);
                }
                changed.extend(writing.forget_long_deleted()?);
                writing.keep_clock()?;
                transaction.commit()?;
                Ok(changed)
            })()
            .map_err(|error: StoreError| error.0);
            let _ = response.send(result);
        }
    }
}

struct Writing<'a> {
    transaction: &'a Transaction<'a>,
    clock: Stamp,
    now_ms: u64,
    /// Moves with every contact stored: what a reader compares to know whether anything is new.
    sequence: i64,
}

impl<'a> Writing<'a> {
    fn begin(transaction: &'a Transaction<'a>, now_ms: u64) -> Result<Self, StoreError> {
        let (r, ms, n, sequence): (String, i64, i64, i64) = transaction.query_row(
            "SELECT replica, ms, n, sequence FROM person_contacts_clock",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        Ok(Self {
            transaction,
            clock: Stamp {
                ms: u64::try_from(ms).unwrap_or_default(),
                n: u64::try_from(n).unwrap_or_default(),
                r,
            },
            now_ms,
            sequence,
        })
    }

    fn apply(&mut self, change: ContactChange) -> Result<Option<ContactRecord>, StoreError> {
        match change {
            ContactChange::Create { id, details } => {
                if self.held(&id)?.is_some() {
                    return Err(StoreError(format!("contact {id} is already there")));
                }
                let record = ContactRecord::new(id, &details, &self.stamp());
                self.store(record).map(Some)
            }
            ContactChange::Write { id, was, now } => {
                let mut record = self.known(&id)?;
                let stamp = self.stamp();
                if !record.write(&was, &now, &stamp) {
                    return Ok(None);
                }
                self.store(record).map(Some)
            }
            ContactChange::Delete { id } => {
                let mut record = self.known(&id)?;
                if !record.delete() {
                    return Ok(None);
                }
                self.store(record).map(Some)
            }
            ContactChange::Merge(theirs) => {
                if let Some(latest) = theirs.latest() {
                    self.clock = observe(&self.clock, latest, self.now_ms);
                }
                let record = match self.held(theirs.id())? {
                    Some(mut held) => {
                        if !held.merge(&theirs) {
                            return Ok(None);
                        }
                        held
                    }
                    None => theirs,
                };
                self.store(record).map(Some)
            }
            ContactChange::ReadFrom { kernel, read } => {
                self.transaction.execute(
                    "INSERT OR REPLACE INTO person_contacts_read (kernel, store, sequence) VALUES (?1, ?2, ?3)",
                    params![kernel, read.store, whole(read.sequence)],
                )?;
                Ok(None)
            }
            ContactChange::AgreeOnCard(BookCard {
                uid,
                contact_id,
                card,
                photo,
            }) => {
                self.transaction.execute(
                    "INSERT OR REPLACE INTO person_contacts_book_cards (uid, contact_id, card, photo) VALUES (?1, ?2, ?3, ?4)",
                    params![uid, contact_id, card, photo],
                )?;
                Ok(None)
            }
            ContactChange::ForgetCard { uid } => {
                self.transaction.execute(
                    "DELETE FROM person_contacts_book_cards WHERE uid = ?1",
                    params![uid],
                )?;
                Ok(None)
            }
            ContactChange::BeginExchange(BookExchange {
                copy,
                since_ms,
                ended,
            }) => {
                self.transaction.execute(
                    "INSERT OR REPLACE INTO person_contacts_exchange (only_row, copy, since_ms, ended) VALUES (1, ?1, ?2, ?3)",
                    params![copy, whole(since_ms), ended],
                )?;
                Ok(None)
            }
            ContactChange::EndExchange(cards) => {
                self.transaction
                    .execute("UPDATE person_contacts_exchange SET ended = 1", [])?;
                self.transaction
                    .execute("DELETE FROM person_contacts_book_cards", [])?;
                for card in cards {
                    self.apply(ContactChange::AgreeOnCard(card))?;
                }
                Ok(None)
            }
        }
    }

    /// While the address book is followed, a contact whose card is still in it waits: a change of the card may bring
    /// it back.
    fn forget_long_deleted(&mut self) -> Result<Vec<ContactRecord>, StoreError> {
        let before = whole(self.now_ms.saturating_sub(KEEP_DELETED_MS));
        let ids = self
            .transaction
            .prepare(
                "SELECT id FROM person_contacts WHERE deleted_ms <= ?1
                 AND NOT EXISTS (
                     SELECT 1 FROM person_contacts_book_cards AS card, person_contacts_exchange AS exchange
                     WHERE card.contact_id = person_contacts.id AND exchange.ended = 0
                 )",
            )?
            .query_map(params![before], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        let mut forgotten = Vec::new();
        for id in ids {
            let mut record = self.known(&id)?;
            if record.forget_details() {
                forgotten.push(self.store(record)?);
            }
            self.transaction.execute(
                "DELETE FROM person_contacts_book_cards WHERE contact_id = ?1",
                params![id],
            )?;
            // Nothing is left to forget, so the next change does not look at it again.
            self.transaction.execute(
                "UPDATE person_contacts SET deleted_ms = NULL WHERE id = ?1",
                params![id],
            )?;
        }
        Ok(forgotten)
    }

    fn stamp(&mut self) -> Stamp {
        self.clock = next(&self.clock, self.now_ms);
        self.clock.clone()
    }

    fn held(&self, id: &str) -> Result<Option<ContactRecord>, StoreError> {
        self.transaction
            .query_row(
                "SELECT record_json FROM person_contacts WHERE id = ?1",
                params![id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(|text| read_record(id, &text))
            .transpose()
    }

    fn known(&self, id: &str) -> Result<ContactRecord, StoreError> {
        self.held(id)?
            .ok_or_else(|| StoreError(format!("there is no contact {id}")))
    }

    fn store(&mut self, record: ContactRecord) -> Result<ContactRecord, StoreError> {
        self.sequence += 1;
        self.transaction.execute(
            "INSERT INTO person_contacts (id, sequence, record_json, deleted_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET sequence = excluded.sequence, record_json = excluded.record_json,
                 deleted_ms = CASE WHEN excluded.deleted_ms IS NULL THEN NULL
                     ELSE COALESCE(deleted_ms, excluded.deleted_ms) END",
            params![
                record.id(),
                self.sequence,
                write_record(&record)?,
                record.is_deleted().then(|| whole(self.now_ms)),
            ],
        )?;
        Ok(record)
    }

    fn keep_clock(&self) -> Result<(), StoreError> {
        self.transaction.execute(
            "UPDATE person_contacts_clock SET ms = ?1, n = ?2, sequence = ?3",
            params![whole(self.clock.ms), whole(self.clock.n), self.sequence],
        )?;
        Ok(())
    }
}

fn here(connection: &Connection) -> rusqlite::Result<ReadUpTo> {
    connection.query_row(
        "SELECT replica, sequence FROM person_contacts_clock",
        [],
        read_up_to,
    )
}

fn read_up_to(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReadUpTo> {
    Ok(ReadUpTo {
        store: row.get(0)?,
        sequence: u64::try_from(row.get::<_, i64>(1)?).unwrap_or_default(),
    })
}

/// A count as the database holds it.
fn whole(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn write_record(record: &ContactRecord) -> Result<String, StoreError> {
    serde_json::to_string(record)
        .map_err(|_| StoreError(format!("contact {} cannot be written", record.id())))
}

fn read_record(id: &str, text: &str) -> Result<ContactRecord, StoreError> {
    // The reader's own message could quote the record.
    serde_json::from_str(text).map_err(|error| {
        StoreError(format!(
            "the stored contact {id} is damaged at column {}",
            error.column()
        ))
    })
}

struct StoreError(String);

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self(error.to_string())
    }
}

fn state_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "person_contacts.durable_state",
        message: format!("the contact store failed: {message}"),
    }
}

#[cfg(test)]
#[path = "person_contacts_tests.rs"]
mod tests;
