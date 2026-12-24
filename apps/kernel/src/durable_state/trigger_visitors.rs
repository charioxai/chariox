//! MP-08/MP-10/MP-11: who sent an HTTP trigger's request. A visitor's value is random and signed
//! for one trigger; the kernel keeps only its hash, with the requests it sent and the prompts that
//! continue them, so a late answer still finds its visitor.
use super::{DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use sha2::{Digest, Sha256};

const VALUE_BYTES: usize = 32;

/// Runs after the task table exists: a task that goes on under another prompt keeps its visitor.
pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS durable_trigger_visitor_keys (
            session_id TEXT NOT NULL, trigger_id TEXT NOT NULL, signing_key BLOB NOT NULL,
            PRIMARY KEY (session_id, trigger_id)
        );
        CREATE TABLE IF NOT EXISTS durable_visitor_requests (
            position INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL, trigger_id TEXT NOT NULL, visitor TEXT NOT NULL,
            prompt_id TEXT NOT NULL, input TEXT NOT NULL, sent_at_ms INTEGER NOT NULL,
            from_page INTEGER NOT NULL,
            UNIQUE (session_id, prompt_id)
        );
        CREATE INDEX IF NOT EXISTS durable_visitor_requests_visitor
            ON durable_visitor_requests (session_id, trigger_id, visitor, position);
        CREATE TABLE IF NOT EXISTS durable_visitor_continuations (
            session_id TEXT NOT NULL, prompt_id TEXT NOT NULL, request_prompt_id TEXT NOT NULL,
            position INTEGER NOT NULL,
            PRIMARY KEY (session_id, prompt_id)
        );
        CREATE INDEX IF NOT EXISTS durable_visitor_continuations_request
            ON durable_visitor_continuations (session_id, request_prompt_id, position);
        CREATE TRIGGER IF NOT EXISTS durable_visitor_continuations_task_moved
        AFTER UPDATE OF prompt_id ON agent_tasks
        WHEN NEW.prompt_id <> OLD.prompt_id AND NEW.prompt_id <> NEW.task_id
        BEGIN
            INSERT OR IGNORE INTO durable_visitor_continuations
                (session_id, prompt_id, request_prompt_id, position)
            SELECT NEW.room_id, NEW.prompt_id, NEW.task_id,
                (SELECT COUNT(*) FROM durable_visitor_continuations
                 WHERE session_id = NEW.room_id AND request_prompt_id = NEW.task_id)
            FROM durable_visitor_requests
            WHERE session_id = NEW.room_id AND prompt_id = NEW.task_id;
        END;
        CREATE TRIGGER IF NOT EXISTS durable_trigger_visitors_session_deleted
        AFTER INSERT ON durable_state_events WHEN NEW.kind = 'session.deleted'
        BEGIN
            DELETE FROM durable_trigger_visitor_keys WHERE session_id = NEW.subject_id;
            DELETE FROM durable_visitor_requests WHERE session_id = NEW.subject_id;
            DELETE FROM durable_visitor_continuations WHERE session_id = NEW.subject_id;
        END;
        CREATE TABLE IF NOT EXISTS durable_visitor_agents (
            agent_id TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL, trigger_id TEXT NOT NULL, visitor TEXT NOT NULL,
            last_used_at_ms INTEGER NOT NULL, retired INTEGER NOT NULL DEFAULT 0
        );
        CREATE UNIQUE INDEX IF NOT EXISTS durable_visitor_agents_current
            ON durable_visitor_agents (session_id, trigger_id, visitor) WHERE retired = 0;
        CREATE INDEX IF NOT EXISTS durable_visitor_agents_trigger
            ON durable_visitor_agents (session_id, trigger_id);
        CREATE TRIGGER IF NOT EXISTS durable_visitor_agents_session_deleted
        AFTER INSERT ON durable_state_events WHEN NEW.kind = 'session.deleted'
        BEGIN
            DELETE FROM durable_visitor_agents WHERE session_id = NEW.subject_id;
        END;",
    )?;
    let names_agent: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('durable_visitor_requests')
         WHERE name = 'agent_id')",
        [],
        |row| row.get(0),
    )?;
    if !names_agent {
        connection.execute(
            "ALTER TABLE durable_visitor_requests ADD COLUMN agent_id TEXT",
            [],
        )?;
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) enum TriggerVisitorWrite {
    /// The trigger's signing key; the first one stays.
    Key {
        session_id: String,
        trigger_id: String,
        signing_key: [u8; VALUE_BYTES],
    },
    Request {
        session_id: String,
        trigger_id: String,
        visitor: String,
        prompt_id: String,
        input: String,
        sent_at_ms: u64,
        from_page: bool,
        agent_id: String,
    },
    /// This visitor's own agent from now on.
    Agent {
        session_id: String,
        trigger_id: String,
        visitor: String,
        agent_id: String,
        used_at_ms: u64,
    },
    AgentUsed {
        agent_id: String,
        used_at_ms: u64,
    },
    /// The visitor's next request starts another agent; what this one answered stays theirs.
    AgentRetired {
        agent_id: String,
    },
    /// A request sent once more is the same visitor's request.
    Resend {
        session_id: String,
        original_prompt_id: String,
        prompt_id: String,
        sent_at_ms: u64,
    },
    /// The agent never got this request.
    NotSent {
        session_id: String,
        prompt_id: String,
    },
}

pub(super) fn apply(
    transaction: &Transaction<'_>,
    write: &TriggerVisitorWrite,
) -> rusqlite::Result<u64> {
    let changed = match write {
        TriggerVisitorWrite::Key {
            session_id,
            trigger_id,
            signing_key,
        } => transaction.execute(
            "INSERT OR IGNORE INTO durable_trigger_visitor_keys
             (session_id, trigger_id, signing_key) VALUES (?1, ?2, ?3)",
            params![session_id, trigger_id, signing_key.as_slice()],
        )?,
        TriggerVisitorWrite::Request {
            session_id,
            trigger_id,
            visitor,
            prompt_id,
            input,
            sent_at_ms,
            from_page,
            agent_id,
        } => transaction.execute(
            "INSERT INTO durable_visitor_requests
             (session_id, trigger_id, visitor, prompt_id, input, sent_at_ms, from_page, agent_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                session_id,
                trigger_id,
                visitor,
                prompt_id,
                input,
                *sent_at_ms as i64,
                from_page,
                agent_id
            ],
        )?,
        TriggerVisitorWrite::Agent {
            session_id,
            trigger_id,
            visitor,
            agent_id,
            used_at_ms,
        } => transaction.execute(
            "INSERT INTO durable_visitor_agents
             (agent_id, session_id, trigger_id, visitor, last_used_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                agent_id,
                session_id,
                trigger_id,
                visitor,
                *used_at_ms as i64
            ],
        )?,
        TriggerVisitorWrite::AgentUsed {
            agent_id,
            used_at_ms,
        } => transaction.execute(
            "UPDATE durable_visitor_agents SET last_used_at_ms = ?2 WHERE agent_id = ?1",
            params![agent_id, *used_at_ms as i64],
        )?,
        TriggerVisitorWrite::AgentRetired { agent_id } => transaction.execute(
            "UPDATE durable_visitor_agents SET retired = 1 WHERE agent_id = ?1",
            params![agent_id],
        )?,
        TriggerVisitorWrite::Resend {
            session_id,
            original_prompt_id,
            prompt_id,
            sent_at_ms,
        } => transaction.execute(
            "INSERT INTO durable_visitor_requests
             (session_id, trigger_id, visitor, prompt_id, input, sent_at_ms, from_page, agent_id)
             SELECT session_id, trigger_id, visitor, ?3, input, ?4, from_page, agent_id
             FROM durable_visitor_requests WHERE session_id = ?1 AND prompt_id = ?2",
            params![
                session_id,
                original_prompt_id,
                prompt_id,
                *sent_at_ms as i64
            ],
        )?,
        TriggerVisitorWrite::NotSent {
            session_id,
            prompt_id,
        } => transaction.execute(
            "DELETE FROM durable_visitor_requests WHERE session_id = ?1 AND prompt_id = ?2",
            params![session_id, prompt_id],
        )?,
    };
    Ok(changed as u64)
}

/// A visitor the kernel recognised: the hash of the value it issued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TriggerVisitor(String);

/// Who sent a request: a browser with the trigger's page, or a program that reads one answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VisitorSender {
    pub(crate) visitor: TriggerVisitor,
    pub(crate) from_page: bool,
}

/// One request of a visitor, as its page lists it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VisitorRequest {
    pub position: u64,
    pub prompt_id: String,
    pub input: serde_json::Value,
    pub sent_at_ms: u64,
    /// The agent it went to; none before visitors had agents of their own.
    pub agent_id: Option<String>,
}

/// The agent only one visitor talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VisitorAgent {
    pub agent_id: String,
    pub last_used_at_ms: u64,
}

fn failed(error: impl std::fmt::Display) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "durable_state.trigger_visitors",
        message: error.to_string(),
    }
}

fn signature(key: &[u8], session_id: &str, trigger_id: &str, random: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    for part in [session_id.as_bytes(), trigger_id.as_bytes(), random] {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    mac
}

fn visitor_of(value: &str) -> TriggerVisitor {
    TriggerVisitor(format!("{:x}", Sha256::digest(value.as_bytes())))
}

fn request_from(row: &Row<'_>) -> rusqlite::Result<VisitorRequest> {
    Ok(VisitorRequest {
        position: row.get::<_, i64>(0)? as u64,
        prompt_id: row.get(1)?,
        input: serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or_default(),
        sent_at_ms: row.get::<_, i64>(3)? as u64,
        agent_id: row.get(4)?,
    })
}

impl DurableKernelStateStore {
    /// A new visitor of this trigger: the value its browser keeps, and who it is here.
    pub(crate) fn new_trigger_visitor(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<(String, TriggerVisitor), DaemonError> {
        let mut fresh = [0_u8; VALUE_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut fresh);
        let key = match self.trigger_visitor_key(session_id, trigger_id)? {
            Some(key) => key,
            None => {
                self.write_trigger_visitor(TriggerVisitorWrite::Key {
                    session_id: session_id.into(),
                    trigger_id: trigger_id.into(),
                    signing_key: fresh,
                })?;
                self.trigger_visitor_key(session_id, trigger_id)?
                    .ok_or_else(|| failed("the visitor key was not stored"))?
            }
        };
        let mut random = [0_u8; VALUE_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut random);
        let signed = signature(&key, session_id, trigger_id, &random)
            .finalize()
            .into_bytes();
        let value = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(random),
            URL_SAFE_NO_PAD.encode(signed)
        );
        let visitor = visitor_of(&value);
        Ok((value, visitor))
    }

    /// The visitor this value was issued to; none for a value this trigger did not issue.
    pub(crate) fn trigger_visitor(
        &self,
        session_id: &str,
        trigger_id: &str,
        value: &str,
    ) -> Result<Option<TriggerVisitor>, DaemonError> {
        let Some((random, signed)) = value.split_once('.') else {
            return Ok(None);
        };
        let (Ok(random), Ok(signed)) = (
            URL_SAFE_NO_PAD.decode(random),
            URL_SAFE_NO_PAD.decode(signed),
        ) else {
            return Ok(None);
        };
        if random.len() != VALUE_BYTES {
            return Ok(None);
        }
        let key = self.trigger_visitor_key(session_id, trigger_id)?;
        Ok(key
            .filter(|key| {
                signature(key, session_id, trigger_id, &random)
                    .verify_slice(&signed)
                    .is_ok()
            })
            .map(|_| visitor_of(value)))
    }

    fn trigger_visitor_key(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<Option<Vec<u8>>, DaemonError> {
        self.lock_connection("durable_state.trigger_visitors")?
            .query_row(
                "SELECT signing_key FROM durable_trigger_visitor_keys
                 WHERE session_id = ?1 AND trigger_id = ?2",
                params![session_id, trigger_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(failed)
    }

    fn write_trigger_visitor(&self, write: TriggerVisitorWrite) -> Result<(), DaemonError> {
        self.writer
            .execute(DurableWriteOperation::TriggerVisitor(write))
            .map(|_| ())
    }

    /// Recorded before the prompt is submitted, so no answer can exist without its visitor.
    pub(crate) fn record_visitor_request(
        &self,
        session_id: &str,
        trigger_id: &str,
        sender: &VisitorSender,
        prompt_id: &str,
        input: &serde_json::Value,
        sent_at_ms: u64,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        self.write_trigger_visitor(TriggerVisitorWrite::Request {
            session_id: session_id.into(),
            trigger_id: trigger_id.into(),
            visitor: sender.visitor.0.clone(),
            prompt_id: prompt_id.into(),
            input: input.to_string(),
            sent_at_ms,
            from_page: sender.from_page,
            agent_id: agent_id.into(),
        })
    }

    pub(crate) fn record_visitor_agent(
        &self,
        session_id: &str,
        trigger_id: &str,
        visitor: &TriggerVisitor,
        agent_id: &str,
        used_at_ms: u64,
    ) -> Result<(), DaemonError> {
        self.write_trigger_visitor(TriggerVisitorWrite::Agent {
            session_id: session_id.into(),
            trigger_id: trigger_id.into(),
            visitor: visitor.0.clone(),
            agent_id: agent_id.into(),
            used_at_ms,
        })
    }

    pub(crate) fn visitor_agent_used(
        &self,
        agent_id: &str,
        used_at_ms: u64,
    ) -> Result<(), DaemonError> {
        self.write_trigger_visitor(TriggerVisitorWrite::AgentUsed {
            agent_id: agent_id.into(),
            used_at_ms,
        })
    }

    pub(crate) fn retire_visitor_agent(&self, agent_id: &str) -> Result<(), DaemonError> {
        self.write_trigger_visitor(TriggerVisitorWrite::AgentRetired {
            agent_id: agent_id.into(),
        })
    }

    /// The agent this visitor talks to; none before their first request or once it made room.
    pub(crate) fn visitor_agent(
        &self,
        session_id: &str,
        trigger_id: &str,
        visitor: &TriggerVisitor,
    ) -> Result<Option<String>, DaemonError> {
        self.lock_connection("durable_state.trigger_visitors")?
            .query_row(
                "SELECT agent_id FROM durable_visitor_agents
                 WHERE session_id = ?1 AND trigger_id = ?2 AND visitor = ?3 AND retired = 0",
                params![session_id, trigger_id, visitor.0],
                |row| row.get(0),
            )
            .optional()
            .map_err(failed)
    }

    /// The agents this trigger's visitors talk to now, the one unused the longest first.
    pub(crate) fn visitor_agents(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<Vec<VisitorAgent>, DaemonError> {
        self.visitor_agent_rows(
            "SELECT agent_id, last_used_at_ms FROM durable_visitor_agents
             WHERE session_id = ?1 AND trigger_id = ?2 AND retired = 0
             ORDER BY last_used_at_ms, rowid",
            params![session_id, trigger_id],
            |row| {
                Ok(VisitorAgent {
                    agent_id: row.get(0)?,
                    last_used_at_ms: row.get::<_, i64>(1)? as u64,
                })
            },
        )
    }

    /// Every trigger whose visitors have had agents of their own, with its Room.
    pub(crate) fn triggers_with_visitor_agents(
        &self,
    ) -> Result<Vec<(String, String)>, DaemonError> {
        self.visitor_agent_rows(
            "SELECT DISTINCT session_id, trigger_id FROM durable_visitor_agents",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    /// Every agent this trigger's visitors have had, and whether it still answers one.
    pub(crate) fn every_visitor_agent(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<Vec<(String, bool)>, DaemonError> {
        self.visitor_agent_rows(
            "SELECT agent_id, retired = 0 FROM durable_visitor_agents
             WHERE session_id = ?1 AND trigger_id = ?2",
            params![session_id, trigger_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    fn visitor_agent_rows<T>(
        &self,
        query: &str,
        values: impl rusqlite::Params,
        read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, DaemonError> {
        let connection = self.lock_connection("durable_state.trigger_visitors")?;
        let mut statement = connection.prepare_cached(query).map_err(failed)?;
        let rows = statement
            .query_map(values, read)
            .map_err(failed)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed);
        rows
    }

    /// How many agents this trigger's visitors have had, for the next one's name.
    pub(crate) fn visitor_agents_so_far(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<u64, DaemonError> {
        self.lock_connection("durable_state.trigger_visitors")?
            .query_row(
                "SELECT COUNT(*) FROM durable_visitor_agents
                 WHERE session_id = ?1 AND trigger_id = ?2",
                params![session_id, trigger_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count as u64)
            .map_err(failed)
    }

    pub(crate) fn record_visitor_resend(
        &self,
        session_id: &str,
        original_prompt_id: &str,
        prompt_id: &str,
        sent_at_ms: u64,
    ) -> Result<(), DaemonError> {
        self.write_trigger_visitor(TriggerVisitorWrite::Resend {
            session_id: session_id.into(),
            original_prompt_id: original_prompt_id.into(),
            prompt_id: prompt_id.into(),
            sent_at_ms,
        })
    }

    /// Takes back a recorded request whose prompt the agent's queue refused.
    pub(crate) fn forget_unsent_visitor_request(
        &self,
        session_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        self.write_trigger_visitor(TriggerVisitorWrite::NotSent {
            session_id: session_id.into(),
            prompt_id: prompt_id.into(),
        })
    }

    /// How many requests pages sent to this trigger since then; a program's do not count.
    pub(crate) fn page_requests_since(
        &self,
        session_id: &str,
        trigger_id: &str,
        since_ms: u64,
    ) -> Result<u64, DaemonError> {
        self.lock_connection("durable_state.trigger_visitors")?
            .query_row(
                "SELECT COUNT(*) FROM durable_visitor_requests
                 WHERE session_id = ?1 AND trigger_id = ?2 AND from_page = 1 AND sent_at_ms >= ?3",
                params![
                    session_id,
                    trigger_id,
                    i64::try_from(since_ms).unwrap_or(i64::MAX)
                ],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count as u64)
            .map_err(failed)
    }

    /// A visitor's requests, newest first, older than `before`.
    pub(crate) fn visitor_requests(
        &self,
        session_id: &str,
        trigger_id: &str,
        visitor: &TriggerVisitor,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<VisitorRequest>, DaemonError> {
        let connection = self.lock_connection("durable_state.trigger_visitors")?;
        let mut statement = connection
            .prepare_cached(
                "SELECT position, prompt_id, input, sent_at_ms, agent_id FROM durable_visitor_requests
                 WHERE session_id = ?1 AND trigger_id = ?2 AND visitor = ?3
                   AND (?4 IS NULL OR position < ?4)
                 ORDER BY position DESC LIMIT ?5",
            )
            .map_err(failed)?;
        let requests = statement
            .query_map(
                params![
                    session_id,
                    trigger_id,
                    visitor.0,
                    before.map(|position| i64::try_from(position).unwrap_or(i64::MAX)),
                    limit as i64
                ],
                request_from,
            )
            .map_err(failed)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed);
        requests
    }

    /// One request, only when this visitor sent it to this trigger.
    pub(crate) fn visitor_request(
        &self,
        session_id: &str,
        trigger_id: &str,
        visitor: &TriggerVisitor,
        prompt_id: &str,
    ) -> Result<Option<VisitorRequest>, DaemonError> {
        self.lock_connection("durable_state.trigger_visitors")?
            .query_row(
                "SELECT position, prompt_id, input, sent_at_ms, agent_id FROM durable_visitor_requests
                 WHERE session_id = ?1 AND trigger_id = ?2 AND visitor = ?3 AND prompt_id = ?4",
                params![session_id, trigger_id, visitor.0, prompt_id],
                request_from,
            )
            .optional()
            .map_err(failed)
    }

    /// The visitor's request whose work this prompt is: the request itself or what continues it.
    pub(crate) fn visitor_request_of_prompt(
        &self,
        session_id: &str,
        trigger_id: &str,
        visitor: &TriggerVisitor,
        prompt_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        self.lock_connection("durable_state.trigger_visitors")?
            .query_row(
                "SELECT prompt_id FROM durable_visitor_requests
                 WHERE session_id = ?1 AND trigger_id = ?2 AND visitor = ?3
                   AND prompt_id = COALESCE((SELECT request_prompt_id
                       FROM durable_visitor_continuations
                       WHERE session_id = ?1 AND prompt_id = ?4), ?4)",
                params![session_id, trigger_id, visitor.0, prompt_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(failed)
    }

    /// Who sent this request; none for a prompt that no visitor sent.
    pub(crate) fn visitor_sender(
        &self,
        session_id: &str,
        prompt_id: &str,
    ) -> Result<Option<VisitorSender>, DaemonError> {
        self.lock_connection("durable_state.trigger_visitors")?
            .query_row(
                "SELECT visitor, from_page FROM durable_visitor_requests
                 WHERE session_id = ?1 AND prompt_id = ?2",
                params![session_id, prompt_id],
                |row| {
                    Ok(VisitorSender {
                        visitor: TriggerVisitor(row.get(0)?),
                        from_page: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(failed)
    }

    /// The prompts that went on with this request, oldest first.
    pub(crate) fn visitor_request_continuations(
        &self,
        session_id: &str,
        prompt_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        let connection = self.lock_connection("durable_state.trigger_visitors")?;
        let mut statement = connection
            .prepare_cached(
                "SELECT prompt_id FROM durable_visitor_continuations
                 WHERE session_id = ?1 AND request_prompt_id = ?2 ORDER BY position",
            )
            .map_err(failed)?;
        let prompts = statement
            .query_map(params![session_id, prompt_id], |row| row.get(0))
            .map_err(failed)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed);
        prompts
    }
}
