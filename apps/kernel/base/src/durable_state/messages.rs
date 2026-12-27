// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Durable cellular SMS threads, messages, and incoming-text rules stored in the kernel's
//! existing SQLite `DurableKernelStateStore` (row 1039).
//!
//! Message text and phone numbers are never included in logs or error messages.
use super::{message_lock, DurableKernelStateStore};
use crate::error::DaemonError;
use crate::local::{
    MessagesRules, SmsDeliveryState, SmsDirection, SmsMessageRecord, SmsSenderKind,
    SmsThreadSummary,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

pub mod forget;
#[cfg(test)]
mod forget_tests;

pub const RECORD_MESSAGE: &str = "messages.record";
pub const UPDATE_MESSAGE_DELIVERY: &str = "messages.delivery_updated";
const MARK_THREAD_READ: &str = "messages.thread_read";
const DELETE_MESSAGE: &str = "messages.message_deleted";
const DELETE_THREAD: &str = "messages.thread_deleted";
const SET_RULES: &str = "messages.rules_updated";

const PREVIEW_MAX_CHARS: usize = 140;

/// Whether an event of this kind takes readable words out of the file: they are deleted, or locked once read.
pub fn takes_words_away(kind: &str) -> bool {
    [MARK_THREAD_READ, DELETE_MESSAGE, DELETE_THREAD].contains(&kind)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSmsRecord {
    pub message_id: String,
    pub thread_id: String,
    pub owner_user_id: String,
    pub peer: String,
    pub can_reply: bool,
    pub direction: SmsDirection,
    pub state: SmsDeliveryState,
    pub body: String,
    pub timestamp_ms: u64,
    pub read_at_ms: Option<u64>,
    pub sent_by: SmsSenderKind,
    pub agent_id: Option<String>,
    pub session_id: Option<String>,
    pub modem_sms_path: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct UpdateMessageDeliveryEvent {
    owner_user_id: String,
    message_id: String,
    state: SmsDeliveryState,
    modem_sms_path: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
}

/// An outbound SMS whose final delivery outcome is not yet confirmed by the modem.
#[derive(Debug, Clone)]
pub struct PendingOutboundSms {
    pub owner_user_id: String,
    pub message: SmsMessageRecord,
    pub modem_sms_path: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct ThreadReadEvent {
    owner_user_id: String,
    thread_id: String,
    up_to_seq: Option<u64>,
    at_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct DeleteMessageEvent {
    owner_user_id: String,
    message_id: String,
}

#[derive(Serialize, Deserialize)]
struct DeleteThreadEvent {
    owner_user_id: String,
    thread_id: String,
}

#[derive(Serialize, Deserialize)]
struct SetRulesEvent {
    owner_user_id: String,
    rules: MessagesRules,
    updated_at_ms: u64,
}

pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS sms_threads (
            thread_id TEXT PRIMARY KEY,
            owner_user_id TEXT NOT NULL,
            peer TEXT NOT NULL,
            can_reply INTEGER NOT NULL,
            last_message_preview TEXT NOT NULL,
            last_message_direction TEXT NOT NULL,
            last_message_at_ms INTEGER NOT NULL,
            unread_count INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS sms_threads_owner_time
            ON sms_threads (owner_user_id, last_message_at_ms DESC, thread_id ASC);
        CREATE TABLE IF NOT EXISTS sms_messages (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            message_id TEXT UNIQUE NOT NULL,
            thread_id TEXT NOT NULL,
            owner_user_id TEXT NOT NULL,
            peer TEXT NOT NULL,
            direction TEXT NOT NULL,
            state TEXT NOT NULL,
            body TEXT NOT NULL,
            timestamp_ms INTEGER NOT NULL,
            read_at_ms INTEGER,
            sent_by TEXT NOT NULL,
            agent_id TEXT,
            session_id TEXT,
            modem_sms_path TEXT,
            error_code TEXT,
            error_message TEXT
        );
        CREATE INDEX IF NOT EXISTS sms_messages_thread_seq
            ON sms_messages (owner_user_id, thread_id, seq DESC);
        CREATE INDEX IF NOT EXISTS sms_messages_modem_path
            ON sms_messages (owner_user_id, modem_sms_path);
        CREATE TABLE IF NOT EXISTS sms_rules (
            owner_user_id TEXT PRIMARY KEY,
            rules_json TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );",
    )?;
    for (table, column) in [
        ("sms_messages", "sealed_body"),
        ("sms_threads", "last_message_id"),
    ] {
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |row| row.get(0),
        )?;
        if !exists {
            connection.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"), [])?;
        }
    }
    forget::initialize(connection)
}

pub fn apply_event(tx: &Transaction<'_>, kind: &str, payload: &str) -> rusqlite::Result<()> {
    let decode =
        |error: serde_json::Error| rusqlite::Error::ToSqlConversionFailure(Box::new(error));
    match kind {
        RECORD_MESSAGE => {
            let mut record: StoredSmsRecord = serde_json::from_str(payload).map_err(decode)?;
            let known = record.direction == SmsDirection::Outbound || record.read_at_ms.is_some();
            let sealed = match known {
                true => message_lock::seal(tx, &record.message_id, &record.body)?,
                false => None,
            };
            if sealed.is_some() {
                record.body.clear();
            }
            let inserted = tx.execute(
                "INSERT INTO sms_messages (
                    message_id, thread_id, owner_user_id, peer, direction, state, body,
                    timestamp_ms, read_at_ms, sent_by, agent_id, session_id, modem_sms_path,
                    error_code, error_message, sealed_body
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(message_id) DO NOTHING",
                params![
                    record.message_id,
                    record.thread_id,
                    record.owner_user_id,
                    record.peer,
                    direction_text(record.direction),
                    state_text(record.state),
                    record.body,
                    record.timestamp_ms as i64,
                    record.read_at_ms.map(|ms| ms as i64),
                    sender_text(record.sent_by),
                    record.agent_id,
                    record.session_id,
                    record.modem_sms_path,
                    record.error_code,
                    record.error_message,
                    sealed,
                ],
            )?;
            if inserted > 0 {
                recompute_thread(
                    tx,
                    &record.owner_user_id,
                    &record.thread_id,
                    Some((&record.peer, record.can_reply)),
                )?;
            }
            Ok(())
        }
        UPDATE_MESSAGE_DELIVERY => {
            let event: UpdateMessageDeliveryEvent =
                serde_json::from_str(payload).map_err(decode)?;
            // Only unconfirmed outbound rows may transition; once Sent or Failed, a late stale
            // update must never overwrite the settled state.
            tx.execute(
                "UPDATE sms_messages
                 SET state = ?1,
                     modem_sms_path = COALESCE(?2, modem_sms_path),
                     error_code = ?3,
                     error_message = ?4
                 WHERE owner_user_id = ?5
                   AND message_id = ?6
                   AND direction = 'outbound'
                   AND state IN ('sending', 'uncertain')",
                params![
                    state_text(event.state),
                    event.modem_sms_path,
                    event.error_code,
                    event.error_message,
                    event.owner_user_id,
                    event.message_id,
                ],
            )?;
            Ok(())
        }
        MARK_THREAD_READ => {
            let event: ThreadReadEvent = serde_json::from_str(payload).map_err(decode)?;
            if let Some(up_to) = event.up_to_seq {
                tx.execute(
                    "UPDATE sms_messages
                     SET read_at_ms = ?1
                     WHERE owner_user_id = ?2 AND thread_id = ?3
                       AND direction = 'inbound' AND read_at_ms IS NULL AND seq <= ?4",
                    params![
                        event.at_ms as i64,
                        event.owner_user_id,
                        event.thread_id,
                        up_to as i64
                    ],
                )?;
            } else {
                tx.execute(
                    "UPDATE sms_messages
                     SET read_at_ms = ?1
                     WHERE owner_user_id = ?2 AND thread_id = ?3
                       AND direction = 'inbound' AND read_at_ms IS NULL",
                    params![event.at_ms as i64, event.owner_user_id, event.thread_id],
                )?;
            }
            let (owner, thread) = (event.owner_user_id.as_str(), event.thread_id.as_str());
            message_lock::lock_read(tx, Some((owner, thread)))?;
            recompute_thread(tx, owner, thread, None)
        }
        DELETE_MESSAGE => {
            let event: DeleteMessageEvent = serde_json::from_str(payload).map_err(decode)?;
            let thread_id: Option<String> = tx
                .query_row(
                    "SELECT thread_id FROM sms_messages
                     WHERE owner_user_id = ?1 AND message_id = ?2",
                    params![event.owner_user_id, event.message_id],
                    |row| row.get(0),
                )
                .optional()?;
            tx.execute(
                "DELETE FROM sms_messages WHERE owner_user_id = ?1 AND message_id = ?2",
                params![event.owner_user_id, event.message_id],
            )?;
            if let Some(thread_id) = thread_id {
                recompute_thread(tx, &event.owner_user_id, &thread_id, None)?;
            }
            forget::rewrite_remaining_texts(tx)
        }
        DELETE_THREAD => {
            let event: DeleteThreadEvent = serde_json::from_str(payload).map_err(decode)?;
            tx.execute(
                "DELETE FROM sms_messages WHERE owner_user_id = ?1 AND thread_id = ?2",
                params![event.owner_user_id, event.thread_id],
            )?;
            // Without a text left the conversation goes.
            recompute_thread(tx, &event.owner_user_id, &event.thread_id, None)?;
            forget::rewrite_remaining_texts(tx)
        }
        SET_RULES => {
            let event: SetRulesEvent = serde_json::from_str(payload).map_err(decode)?;
            let json = serde_json::to_string(&event.rules).map_err(decode)?;
            tx.execute(
                "INSERT INTO sms_rules (owner_user_id, rules_json, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(owner_user_id) DO UPDATE SET
                   rules_json = excluded.rules_json,
                   updated_at_ms = excluded.updated_at_ms",
                params![event.owner_user_id, json, event.updated_at_ms as i64],
            )?;
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn recompute_thread(
    tx: &Transaction<'_>,
    owner_user_id: &str,
    thread_id: &str,
    peer_info: Option<(&str, bool)>,
) -> rusqlite::Result<()> {
    let latest: Option<(String, String, String, i64, String)> = tx
        .query_row(
            "SELECT peer, body, direction, timestamp_ms, message_id
             FROM sms_messages
             WHERE owner_user_id = ?1 AND thread_id = ?2
             ORDER BY timestamp_ms DESC, seq DESC
             LIMIT 1",
            params![owner_user_id, thread_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((msg_peer, body, direction, timestamp_ms, message_id)) = latest else {
        tx.execute(
            "DELETE FROM sms_threads WHERE owner_user_id = ?1 AND thread_id = ?2",
            params![owner_user_id, thread_id],
        )?;
        return Ok(());
    };
    let unread_count: i64 = tx.query_row(
        "SELECT count(*) FROM sms_messages
         WHERE owner_user_id = ?1 AND thread_id = ?2
           AND direction = 'inbound' AND read_at_ms IS NULL",
        params![owner_user_id, thread_id],
        |row| row.get(0),
    )?;
    let existing_can_reply: Option<bool> = tx
        .query_row(
            "SELECT can_reply FROM sms_threads WHERE owner_user_id = ?1 AND thread_id = ?2",
            params![owner_user_id, thread_id],
            |row| Ok(row.get::<_, i64>(0)? != 0),
        )
        .optional()?;
    let (peer, can_reply) = match peer_info {
        Some((peer, can_reply)) => (peer.to_string(), can_reply),
        None => (
            msg_peer.clone(),
            existing_can_reply.unwrap_or_else(|| msg_peer.starts_with('+')),
        ),
    };
    let preview = preview_snippet(&body);
    tx.execute(
        "INSERT INTO sms_threads (
            thread_id, owner_user_id, peer, can_reply, last_message_preview,
            last_message_direction, last_message_at_ms, unread_count, last_message_id
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(thread_id) DO UPDATE SET
            peer = excluded.peer,
            can_reply = excluded.can_reply,
            last_message_preview = excluded.last_message_preview,
            last_message_direction = excluded.last_message_direction,
            last_message_at_ms = excluded.last_message_at_ms,
            unread_count = excluded.unread_count,
            last_message_id = excluded.last_message_id",
        params![
            thread_id,
            owner_user_id,
            peer,
            if can_reply { 1 } else { 0 },
            preview,
            direction,
            timestamp_ms,
            unread_count,
            message_id,
        ],
    )?;
    Ok(())
}

/// Moves every text of `old` to `new` and answers the threads that got a new id. The
/// id is made from the owner and the other number, so a later text from the same
/// number lands in the same thread; a thread both people have becomes one. When accounts
/// of one person are `joined`, rules for numbers that `new` has none for come along.
pub fn enroll_owner_in(
    tx: &Transaction<'_>,
    old: &str,
    new: &str,
    joined: bool,
) -> rusqlite::Result<Vec<(String, String)>> {
    // The words move to other pages: a later deletion must not leave them in the old ones.
    let mut moved = Vec::new();
    super::overwriting_deleted(tx, || {
        moved = move_texts(tx, old, new, joined)?;
        Ok(())
    })?;
    Ok(moved)
}

fn move_texts(
    tx: &Transaction<'_>,
    old: &str,
    new: &str,
    joined: bool,
) -> rusqlite::Result<Vec<(String, String)>> {
    let threads = tx
        .prepare("SELECT thread_id, peer, can_reply FROM sms_threads WHERE owner_user_id = ?1")?
        .query_map([old], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? != 0))
        })?
        .collect::<rusqlite::Result<Vec<(String, String, bool)>>>()?;
    let mut moved = Vec::with_capacity(threads.len());
    for (thread, peer, can_reply) in threads {
        let own_id = crate::messages::normalize::thread_id_for_peer(new, &peer);
        tx.execute(
            "UPDATE sms_messages SET owner_user_id = ?1, thread_id = ?2
             WHERE owner_user_id = ?3 AND thread_id = ?4",
            params![new, own_id, old, thread],
        )?;
        tx.execute(
            "DELETE FROM sms_threads WHERE owner_user_id = ?1 AND thread_id = ?2",
            params![old, thread],
        )?;
        recompute_thread(tx, new, &own_id, Some((&peer, can_reply)))?;
        moved.push((thread, own_id));
    }
    if joined {
        add_rules(tx, old, new)?;
    }
    tx.execute(
        "UPDATE OR IGNORE sms_rules SET owner_user_id = ?1 WHERE owner_user_id = ?2",
        params![new, old],
    )?;
    // Their own rules won. What is left holds private instructions the next person who signs
    // in must not get.
    tx.execute("DELETE FROM sms_rules WHERE owner_user_id = ?1", [old])?;
    Ok(moved)
}

/// Adds what the rules of `new` do not say from those of `old`, if both have some. The rule
/// for all other numbers stays that of `new`: "off" is also what an unset one says, and
/// nobody's texts may be answered by themselves only because accounts were joined.
fn add_rules(tx: &Transaction<'_>, old: &str, new: &str) -> rusqlite::Result<()> {
    let unreadable =
        |error: serde_json::Error| rusqlite::Error::ToSqlConversionFailure(Box::new(error));
    let read = |owner: &str| -> rusqlite::Result<Option<MessagesRules>> {
        tx.query_row(
            "SELECT rules_json FROM sms_rules WHERE owner_user_id = ?1",
            [owner],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|rules| serde_json::from_str(&rules).map_err(unreadable))
        .transpose()
    };
    let (Some(theirs), Some(mut own)) = (read(old)?, read(new)?) else {
        return Ok(());
    };
    for rule in theirs.contact_rules {
        if !own.contact_rules.iter().any(|kept| kept.peer == rule.peer) {
            own.contact_rules.push(rule);
        }
    }
    own.default_agent = own.default_agent.or(theirs.default_agent);
    tx.execute(
        "UPDATE sms_rules SET rules_json = ?1 WHERE owner_user_id = ?2",
        params![serde_json::to_string(&own).map_err(unreadable)?, new],
    )?;
    Ok(())
}

pub fn preview_snippet(body: &str) -> String {
    let single_line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let preview: String = chars.by_ref().take(PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

fn direction_text(direction: SmsDirection) -> &'static str {
    match direction {
        SmsDirection::Inbound => "inbound",
        SmsDirection::Outbound => "outbound",
    }
}

fn parse_direction(raw: &str) -> SmsDirection {
    match raw {
        "outbound" => SmsDirection::Outbound,
        _ => SmsDirection::Inbound,
    }
}

fn state_text(state: SmsDeliveryState) -> &'static str {
    match state {
        SmsDeliveryState::Sending => "sending",
        SmsDeliveryState::Uncertain => "uncertain",
        SmsDeliveryState::Sent => "sent",
        SmsDeliveryState::Failed => "failed",
        SmsDeliveryState::Received => "received",
    }
}

fn parse_state(raw: &str) -> SmsDeliveryState {
    match raw {
        "sending" => SmsDeliveryState::Sending,
        "uncertain" => SmsDeliveryState::Uncertain,
        "sent" => SmsDeliveryState::Sent,
        "failed" => SmsDeliveryState::Failed,
        _ => SmsDeliveryState::Received,
    }
}

fn sender_text(sender: SmsSenderKind) -> &'static str {
    match sender {
        SmsSenderKind::Person => "person",
        SmsSenderKind::Agent => "agent",
        SmsSenderKind::Peer => "peer",
    }
}

fn parse_sender(raw: &str) -> SmsSenderKind {
    match raw {
        "person" => SmsSenderKind::Person,
        "agent" => SmsSenderKind::Agent,
        _ => SmsSenderKind::Peer,
    }
}

fn to_payload<T: Serialize>(value: &T) -> Result<serde_json::Value, DaemonError> {
    serde_json::to_value(value).map_err(|_| DaemonError::LocalTransport {
        operation: "durable_state.messages.encode",
        message: "failed to serialize message state".into(),
    })
}

fn read_error(operation: &'static str) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: "failed to read message state".into(),
    }
}

impl DurableKernelStateStore {
    pub fn record_sms_message(
        &self,
        record: StoredSmsRecord,
    ) -> Result<SmsMessageRecord, DaemonError> {
        let message_id = record.message_id.clone();
        let (owner, body) = (record.owner_user_id.clone(), record.body.clone());
        self.append_event(
            RECORD_MESSAGE,
            Some(message_id.clone()),
            to_payload(&record)?,
        )?;
        let mut message = self
            .get_sms_message(&owner, &message_id)?
            .ok_or_else(|| read_error("durable_state.messages.read_after_write"))?;
        // Who writes it knows the words, also while the Vault is closed.
        message.body = body;
        message.text_locked = None;
        Ok(message)
    }

    /// Transitions an unconfirmed outbound SMS (`sending` or `uncertain`) to a new delivery state.
    /// Returns `Ok(Some(updated))` when the row existed and changed, or `Ok(None)` if it was
    /// already settled (`sent` / `failed`) or deleted.
    pub fn update_sms_delivery(
        &self,
        owner_user_id: &str,
        message_id: &str,
        state: SmsDeliveryState,
        modem_sms_path: Option<String>,
        error_code: Option<String>,
        error_message: Option<String>,
    ) -> Result<Option<SmsMessageRecord>, DaemonError> {
        let before = self.get_sms_message(owner_user_id, message_id)?;
        let Some(before) = before else {
            return Ok(None);
        };
        if !matches!(
            before.state,
            SmsDeliveryState::Sending | SmsDeliveryState::Uncertain
        ) {
            return Ok(None);
        }
        let unchanged = before.state == state
            && before.error_code == error_code
            && before.error_message == error_message
            && modem_sms_path.is_none();
        if unchanged {
            return Ok(None);
        }
        let event = UpdateMessageDeliveryEvent {
            owner_user_id: owner_user_id.into(),
            message_id: message_id.into(),
            state,
            modem_sms_path,
            error_code,
            error_message,
        };
        self.append_event(
            UPDATE_MESSAGE_DELIVERY,
            Some(message_id.to_string()),
            to_payload(&event)?,
        )?;
        self.get_sms_message(owner_user_id, message_id)
    }

    /// Lists all outbound SMS messages for `owner_user_id` whose delivery is still unconfirmed
    /// (`sending` or `uncertain`), preserving their `modem_sms_path` for late reconciliation.
    pub fn list_unconfirmed_outbound_sms(
        &self,
        owner_user_id: &str,
    ) -> Result<Vec<PendingOutboundSms>, DaemonError> {
        let connection = self.lock_connection("durable_state.messages.list_unconfirmed")?;
        let mut stmt = connection
            .prepare(
                "SELECT seq, message_id, thread_id, peer, direction, state, body,
                        timestamp_ms, read_at_ms, sent_by, agent_id, session_id,
                        error_code, error_message, sealed_body, modem_sms_path
                 FROM sms_messages
                 WHERE owner_user_id = ?1
                   AND direction = 'outbound'
                   AND state IN ('sending', 'uncertain')
                 ORDER BY seq ASC",
            )
            .map_err(|_| read_error("durable_state.messages.list_unconfirmed"))?;
        let rows = stmt
            .query_map(params![owner_user_id], |row| {
                let (message, sealed) = row_to_message(row)?;
                let modem_sms_path: Option<String> = row.get(15)?;
                Ok(((message, sealed), modem_sms_path))
            })
            .map_err(|_| read_error("durable_state.messages.list_unconfirmed"))?;
        let collected = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| read_error("durable_state.messages.list_unconfirmed"))?;
        drop(stmt);
        drop(connection);
        let (stored, paths): (Vec<_>, Vec<_>) = collected.into_iter().unzip();
        let opened = message_lock::open_messages(&self.text_lock, stored);
        Ok(opened
            .into_iter()
            .zip(paths)
            .map(|(message, modem_sms_path)| PendingOutboundSms {
                owner_user_id: owner_user_id.to_string(),
                message,
                modem_sms_path,
            })
            .collect())
    }

    pub fn mark_sms_thread_read(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        up_to_seq: Option<u64>,
        at_ms: u64,
    ) -> Result<u32, DaemonError> {
        let event = ThreadReadEvent {
            owner_user_id: owner_user_id.into(),
            thread_id: thread_id.into(),
            up_to_seq,
            at_ms,
        };
        self.append_event(
            MARK_THREAD_READ,
            Some(thread_id.to_string()),
            to_payload(&event)?,
        )?;
        self.sms_unread_count(owner_user_id)
    }

    pub fn delete_sms_message(
        &self,
        owner_user_id: &str,
        message_id: &str,
    ) -> Result<u32, DaemonError> {
        let event = DeleteMessageEvent {
            owner_user_id: owner_user_id.into(),
            message_id: message_id.into(),
        };
        self.append_event(
            DELETE_MESSAGE,
            Some(message_id.to_string()),
            to_payload(&event)?,
        )?;
        forget::empty_write_ahead_file_soon(&self.path);
        self.sms_unread_count(owner_user_id)
    }

    pub fn delete_sms_thread(
        &self,
        owner_user_id: &str,
        thread_id: &str,
    ) -> Result<u32, DaemonError> {
        let event = DeleteThreadEvent {
            owner_user_id: owner_user_id.into(),
            thread_id: thread_id.into(),
        };
        self.append_event(
            DELETE_THREAD,
            Some(thread_id.to_string()),
            to_payload(&event)?,
        )?;
        forget::empty_write_ahead_file_soon(&self.path);
        self.sms_unread_count(owner_user_id)
    }

    pub fn set_sms_rules(
        &self,
        owner_user_id: &str,
        rules: MessagesRules,
        updated_at_ms: u64,
    ) -> Result<MessagesRules, DaemonError> {
        let event = SetRulesEvent {
            owner_user_id: owner_user_id.into(),
            rules: rules.clone(),
            updated_at_ms,
        };
        self.append_event(SET_RULES, Some(owner_user_id.into()), to_payload(&event)?)?;
        Ok(rules)
    }

    pub fn sms_rules(&self, owner_user_id: &str) -> Result<MessagesRules, DaemonError> {
        let connection = self.lock_connection("durable_state.messages.rules")?;
        let raw: Option<String> = connection
            .query_row(
                "SELECT rules_json FROM sms_rules WHERE owner_user_id = ?1",
                params![owner_user_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| read_error("durable_state.messages.rules"))?;
        match raw {
            Some(json) => serde_json::from_str(&json)
                .map_err(|_| read_error("durable_state.messages.rules_decode")),
            None => Ok(MessagesRules::default()),
        }
    }

    pub fn sms_unread_count(&self, owner_user_id: &str) -> Result<u32, DaemonError> {
        let connection = self.lock_connection("durable_state.messages.unread")?;
        let total: i64 = connection
            .query_row(
                "SELECT COALESCE(SUM(unread_count), 0) FROM sms_threads WHERE owner_user_id = ?1",
                params![owner_user_id],
                |row| row.get(0),
            )
            .map_err(|_| read_error("durable_state.messages.unread"))?;
        Ok(total.max(0).min(u32::MAX as i64) as u32)
    }

    /// Whether this text was taken in before, under whichever path the modem gave it then:
    /// ModemManager numbers its texts anew at each start.
    pub fn has_received_sms(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        timestamp_ms: u64,
        body: &str,
        modem_sms_path: &str,
    ) -> Result<bool, DaemonError> {
        let connection = self.lock_connection("durable_state.messages.has_path")?;
        let same_second = || {
            connection
                .prepare(
                    "SELECT message_id, body, sealed_body, modem_sms_path IS ?4 FROM sms_messages
                     WHERE owner_user_id = ?1 AND direction = 'inbound' AND thread_id = ?2 AND timestamp_ms = ?3",
                )?
                .query_map(
                    params![owner_user_id, thread_id, timestamp_ms as i64, modem_sms_path],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )?
                .collect::<rusqlite::Result<Vec<message_lock::StoredText>>>()
        };
        let stored = same_second().map_err(|_| read_error("durable_state.messages.has_path"))?;
        drop(connection);
        Ok(message_lock::is_among(&self.text_lock, &stored, body))
    }

    pub fn find_sms_thread(
        &self,
        owner_user_id: &str,
        thread_id: &str,
    ) -> Result<Option<SmsThreadSummary>, DaemonError> {
        let connection = self.lock_connection("durable_state.messages.find_thread")?;
        let found = connection
            .query_row(
                "SELECT t.thread_id, t.peer, t.can_reply, t.last_message_preview,
                        t.last_message_direction, t.last_message_at_ms, t.unread_count,
                        m.message_id, m.sealed_body
                 FROM sms_threads t LEFT JOIN sms_messages m ON m.message_id = t.last_message_id
                 WHERE t.owner_user_id = ?1 AND t.thread_id = ?2",
                params![owner_user_id, thread_id],
                row_to_thread,
            )
            .optional()
            .map_err(|_| read_error("durable_state.messages.find_thread"))?;
        drop(connection);
        let found = message_lock::open_previews(&self.text_lock, found.into_iter().collect());
        Ok(found.into_iter().next())
    }

    pub fn list_sms_threads(
        &self,
        owner_user_id: &str,
        limit: u32,
        before_ms: Option<u64>,
    ) -> Result<Vec<SmsThreadSummary>, DaemonError> {
        let connection = self.lock_connection("durable_state.messages.list_threads")?;
        let mut stmt = connection
            .prepare(
                "SELECT t.thread_id, t.peer, t.can_reply, t.last_message_preview,
                        t.last_message_direction, t.last_message_at_ms, t.unread_count,
                        m.message_id, m.sealed_body
                 FROM sms_threads t LEFT JOIN sms_messages m ON m.message_id = t.last_message_id
                 WHERE t.owner_user_id = ?1 AND (?2 IS NULL OR t.last_message_at_ms < ?2)
                 ORDER BY t.last_message_at_ms DESC, t.thread_id ASC
                 LIMIT ?3",
            )
            .map_err(|_| read_error("durable_state.messages.list_threads"))?;
        let rows = stmt
            .query_map(
                params![owner_user_id, before_ms.map(|ms| ms as i64), limit as i64,],
                row_to_thread,
            )
            .map_err(|_| read_error("durable_state.messages.list_threads"))?;
        let threads = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| read_error("durable_state.messages.list_threads"))?;
        drop(stmt);
        drop(connection);
        Ok(message_lock::open_previews(&self.text_lock, threads))
    }

    pub fn list_sms_thread_messages(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        limit: u32,
        before_seq: Option<u64>,
    ) -> Result<Vec<SmsMessageRecord>, DaemonError> {
        let connection = self.lock_connection("durable_state.messages.list_messages")?;
        let mut stmt = connection
            .prepare(
                "SELECT seq, message_id, thread_id, peer, direction, state, body,
                        timestamp_ms, read_at_ms, sent_by, agent_id, session_id,
                        error_code, error_message, sealed_body
                 FROM sms_messages
                 WHERE owner_user_id = ?1 AND thread_id = ?2
                   AND (?3 IS NULL OR seq < ?3)
                 ORDER BY seq DESC
                 LIMIT ?4",
            )
            .map_err(|_| read_error("durable_state.messages.list_messages"))?;
        let rows = stmt
            .query_map(
                params![
                    owner_user_id,
                    thread_id,
                    before_seq.map(|seq| seq as i64),
                    limit as i64,
                ],
                row_to_message,
            )
            .map_err(|_| read_error("durable_state.messages.list_messages"))?;
        let mut messages = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| read_error("durable_state.messages.list_messages"))?;
        drop(stmt);
        drop(connection);
        messages.reverse();
        Ok(message_lock::open_messages(&self.text_lock, messages))
    }

    pub fn get_sms_message(
        &self,
        owner_user_id: &str,
        message_id: &str,
    ) -> Result<Option<SmsMessageRecord>, DaemonError> {
        let connection = self.lock_connection("durable_state.messages.get_message")?;
        let found = connection
            .query_row(
                "SELECT seq, message_id, thread_id, peer, direction, state, body,
                        timestamp_ms, read_at_ms, sent_by, agent_id, session_id,
                        error_code, error_message, sealed_body
                 FROM sms_messages
                 WHERE owner_user_id = ?1 AND message_id = ?2",
                params![owner_user_id, message_id],
                row_to_message,
            )
            .optional()
            .map_err(|_| read_error("durable_state.messages.get_message"))?;
        drop(connection);
        let found = message_lock::open_messages(&self.text_lock, found.into_iter().collect());
        Ok(found.into_iter().next())
    }
}

/// A message, and its words apart when they are locked.
fn row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<(SmsMessageRecord, Option<String>)> {
    let message = SmsMessageRecord {
        seq: row.get::<_, i64>(0)?.max(0) as u64,
        message_id: row.get(1)?,
        thread_id: row.get(2)?,
        peer: row.get(3)?,
        direction: parse_direction(&row.get::<_, String>(4)?),
        state: parse_state(&row.get::<_, String>(5)?),
        body: row.get(6)?,
        timestamp_ms: row.get::<_, i64>(7)?.max(0) as u64,
        read_at_ms: row.get::<_, Option<i64>>(8)?.map(|ms| ms.max(0) as u64),
        sent_by: parse_sender(&row.get::<_, String>(9)?),
        agent_id: row.get(10)?,
        session_id: row.get(11)?,
        error_code: row.get(12)?,
        error_message: row.get(13)?,
        text_locked: None,
    };
    Ok((message, row.get(14)?))
}

/// A conversation, and the id and locked words of its newest text when they are locked.
fn row_to_thread(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(SmsThreadSummary, Option<(String, String)>)> {
    let thread = SmsThreadSummary {
        thread_id: row.get(0)?,
        peer: row.get(1)?,
        can_reply: row.get::<_, i64>(2)? != 0,
        contact_name: None,
        last_message_preview: row.get(3)?,
        last_message_direction: parse_direction(&row.get::<_, String>(4)?),
        last_message_at_ms: row.get::<_, i64>(5)?.max(0) as u64,
        unread_count: row.get::<_, i64>(6)?.max(0).min(u32::MAX as i64) as u32,
        text_locked: None,
    };
    let newest: Option<String> = row.get(7)?;
    Ok((thread, newest.zip(row.get(8)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::StoredNotice;

    fn message(message_id: &str, thread_id: &str, body: &str, at_ms: u64) -> StoredSmsRecord {
        StoredSmsRecord {
            message_id: message_id.into(),
            thread_id: thread_id.into(),
            owner_user_id: "owner".into(),
            peer: format!("+1555{thread_id}"),
            can_reply: true,
            direction: SmsDirection::Inbound,
            state: SmsDeliveryState::Received,
            body: body.into(),
            timestamp_ms: at_ms,
            read_at_ms: None,
            sent_by: SmsSenderKind::Peer,
            agent_id: None,
            session_id: None,
            modem_sms_path: None,
            error_code: None,
            error_message: None,
        }
    }

    fn notice(thread_id: &str, body: &str) -> StoredNotice {
        StoredNotice {
            card_id: format!("sms:owner:{thread_id}"),
            owner_user_id: "owner".into(),
            session_id: String::new(),
            agent_id: format!("sms:{thread_id}"),
            title: "Message from GONEWORDS".into(),
            body: Some(body.into()),
            link: Some("chariox://open-messages/GONEWORDS".into()),
            priority: Default::default(),
            created_at_ms: 1_900_000_000_000,
            read: false,
            seen_at_ms: None,
            folded: 0,
        }
    }

    fn holds(directory: &std::path::Path, words: &str) -> bool {
        ["state.sqlite3", "state.sqlite3-wal"].iter().any(|file| {
            std::fs::read(directory.join(file)).is_ok_and(|bytes| {
                bytes
                    .windows(words.len())
                    .any(|part| part == words.as_bytes())
            })
        })
    }

    /// Row 1968: the log of events keeps everything for good, so a text must not be in it, and a deleted one is gone
    /// from the whole file.
    #[test]
    fn row_1968_a_deleted_message_leaves_no_words_in_the_file() {
        let dir = crate::test_support::TestWorktree::new("messages-delete");
        let store = DurableKernelStateStore::open(dir.path().join("state.sqlite3")).unwrap();
        for index in 0..30 {
            let body = format!("GONEWORDS number {index}");
            let id = format!("gone-{index}");
            store
                .record_sms_message(message(&id, "0001", &body, 1_000 + index))
                .unwrap();
            store.replace_person_notice(notice("0001", &body)).unwrap();
        }
        store
            .record_sms_message(message("one", "0002", "KEPTWORDS", 2_000))
            .unwrap();
        store
            .record_sms_message(message("two", "0002", "GONEWORDS single", 2_001))
            .unwrap();
        store
            .replace_person_notice(notice("0002", "GONEWORDS single"))
            .unwrap();
        for event in store.load_events_after(0).unwrap() {
            let logged = event.payload.to_string();
            assert!(
                !logged.contains("WORDS") && !logged.contains("+1555"),
                "the log holds a text: {logged}"
            );
        }
        // The tables got everything.
        let kept = store.get_sms_message("owner", "one").unwrap().unwrap();
        assert_eq!(
            (kept.body.as_str(), kept.peer.as_str()),
            ("KEPTWORDS", "+15550002")
        );

        // In the order of the product: the texts first, then what the notices said of them.
        store.delete_sms_message("owner", "two").unwrap();
        store
            .replace_person_notice(StoredNotice {
                title: "Message from KEPTWORDS".into(),
                link: None,
                ..notice("0002", "KEPTWORDS")
            })
            .unwrap();
        store.delete_sms_thread("owner", "0001").unwrap();
        store
            .remove_person_notice("owner", "sms:owner:0001")
            .unwrap();

        assert!(
            !holds(dir.path(), "GONEWORDS"),
            "a deleted text is still in the file"
        );
        assert!(holds(dir.path(), "KEPTWORDS"));
        let threads = store.list_sms_threads("owner", 10, None).unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].last_message_preview, "KEPTWORDS");

        // A restart brings nothing back, neither from the log nor from the file.
        drop(store);
        let store = DurableKernelStateStore::open(dir.path().join("state.sqlite3")).unwrap();
        assert!(!holds(dir.path(), "GONEWORDS"));
        assert!(store.find_sms_thread("owner", "0001").unwrap().is_none());
        assert!(store.get_sms_message("owner", "two").unwrap().is_none());
        assert_eq!(
            store.get_sms_message("owner", "one").unwrap().unwrap().body,
            "KEPTWORDS"
        );
        let notices = store
            .person_inbox_all_notices("owner", 1_900_000_000_001)
            .unwrap();
        let left: Vec<_> = notices.iter().map(|left| left.body.as_deref()).collect();
        assert_eq!(left, [Some("KEPTWORDS")]);
    }

    /// An older kernel wrote the texts into the log. The first start takes them out, also after a while on the older
    /// kernel again; a text that is still there stays readable.
    #[test]
    fn row_1968_a_start_takes_old_texts_out_of_the_log() {
        let dir = crate::test_support::TestWorktree::new("messages-old-log");
        let path = dir.path().join("state.sqlite3");
        DurableKernelStateStore::open(path.clone())
            .unwrap()
            .record_sms_message(message("one", "0002", "KEPTWORDS", 2_000))
            .unwrap();
        for round in 0..2 {
            let older = Connection::open(&path).unwrap();
            for (kind, payload) in [
                (
                    RECORD_MESSAGE,
                    serde_json::to_string(&message("old", "0001", "GONEWORDS", 1)).unwrap(),
                ),
                (
                    "person_inbox.notice_replaced",
                    serde_json::to_string(&notice("0001", "GONEWORDS")).unwrap(),
                ),
                ("other.event", r#"{"body":"OTHERWORDS"}"#.to_string()),
            ] {
                older
                    .execute(
                        "INSERT INTO durable_state_events
                             (event_id, kind, subject_id, timestamp_ms, payload_json)
                         VALUES (?1, ?2, 'old', 1, ?3)",
                        params![format!("{kind}-{round}"), kind, payload],
                    )
                    .unwrap();
            }
            drop(older);
            assert!(holds(dir.path(), "GONEWORDS"));

            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            assert!(!holds(dir.path(), "GONEWORDS"), "round {round}");
            assert!(holds(dir.path(), "OTHERWORDS"));
            let kept = store.get_sms_message("owner", "one").unwrap().unwrap();
            assert_eq!(kept.body, "KEPTWORDS");
        }
    }
}
