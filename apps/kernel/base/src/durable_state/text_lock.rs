// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1802: what was said on a call lies in this file only locked, once the person's Vault was open (see
//! `secret::private_text`). Names, numbers and times stay readable: they are the call list.
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use super::{message_lock, person_inbox, DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use crate::local::{CallEndCause, CallHandler, CallSnapshot, CallTextLock, CallTranscriptLine};
use crate::secret::private_text::{SealedText, TextKey};

/// Asks the Vault for the closed half with this name.
pub type TextKeys = Arc<dyn Fn(&str) -> TextKey + Send + Sync>;

#[derive(Default)]
pub struct TextLock {
    public_key: RwLock<Option<String>>,
    keys: RwLock<Option<TextKeys>>,
}

impl std::fmt::Debug for TextLock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TextLock")
    }
}

pub fn initialize(connection: &Connection) -> rusqlite::Result<TextLock> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS durable_text_key (
            id INTEGER PRIMARY KEY CHECK (id = 1), public_key TEXT NOT NULL,
            rewrite INTEGER NOT NULL DEFAULT 0
        );",
    )?;
    Ok(TextLock {
        public_key: RwLock::new(public_key_in(connection)?),
        keys: RwLock::default(),
    })
}

/// The open half as the file has it, for a write that must see the same one as its own transaction.
pub fn public_key_in(connection: &Connection) -> rusqlite::Result<Option<String>> {
    connection
        .query_row(
            "SELECT public_key FROM durable_text_key WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
}

impl TextLock {
    pub fn public_key(&self) -> Option<String> {
        self.public_key.read().ok()?.clone()
    }

    pub fn opener(&self) -> Opener {
        Opener {
            keys: self.keys.read().ok().and_then(|keys| keys.clone()),
            asked: HashMap::new(),
        }
    }
}

/// Opens the texts of one answer; it asks the Vault once for each key.
pub struct Opener {
    keys: Option<TextKeys>,
    asked: HashMap<String, TextKey>,
}

impl Opener {
    pub fn open(&mut self, sealed: &SealedText, about: &str) -> Result<String, CallTextLock> {
        let Some(keys) = &self.keys else {
            return Err(CallTextLock::Vault);
        };
        match self
            .asked
            .entry(sealed.key().to_owned())
            .or_insert_with(|| keys(sealed.key()))
        {
            TextKey::Open(private_key) => sealed
                .open(private_key, about)
                .map_err(|_| CallTextLock::OtherVault),
            TextKey::VaultClosed => Err(CallTextLock::Vault),
            TextKey::Missing => Err(CallTextLock::OtherVault),
        }
    }
}

/// The words of a call, each part locked for itself: a summary can be added while the Vault is closed.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedCall {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked: Option<SealedText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<SealedText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lines: Option<SealedText>,
}

/// What the person asked of the call agent, before and during the call.
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Asked {
    handler: String,
    instruction: Option<String>,
    guidance: Vec<String>,
}

fn part(call_id: &str, part: &str) -> String {
    format!("call:{call_id}:{part}")
}

fn seal(
    public_key: &str,
    call_id: &str,
    name: &str,
    text: &str,
) -> Result<SealedText, DaemonError> {
    SealedText::seal(public_key, &part(call_id, name), text)
}

pub fn encode<T: Serialize>(value: &T) -> Result<String, DaemonError> {
    serde_json::to_string(value).map_err(|_| DaemonError::LocalTransport {
        operation: "calls.text_lock",
        message: "failed to encode the text of a call".into(),
    })
}

/// Moves the words out of `call` and `lines`.
pub fn seal_call(
    public_key: &str,
    call: &mut CallSnapshot,
    lines: &mut Vec<CallTranscriptLine>,
) -> Result<SealedCall, DaemonError> {
    let asked = Asked {
        handler: match &mut call.handler {
            CallHandler::Agent { instruction, .. } => std::mem::take(instruction),
            _ => String::new(),
        },
        instruction: call.audit.instruction.take(),
        guidance: std::mem::take(&mut call.audit.guidance),
    };
    let summary = call.audit.summary.take();
    let lines = std::mem::take(lines);
    let seal = |name: &str, text: &str| seal(public_key, &call.call_id, name, text).map(Some);
    Ok(SealedCall {
        asked: match asked == Asked::default() {
            true => None,
            false => seal("asked", &encode(&asked)?)?,
        },
        summary: match &summary {
            None => None,
            Some(summary) => seal("summary", summary)?,
        },
        lines: match lines.is_empty() {
            true => None,
            false => seal("lines", &encode(&lines)?)?,
        },
    })
}

impl SealedCall {
    /// The parts a call read behind a closed Vault could not carry.
    pub fn or(self, stored: SealedCall) -> SealedCall {
        SealedCall {
            asked: self.asked.or(stored.asked),
            summary: self.summary.or(stored.summary),
            lines: self.lines.or(stored.lines),
        }
    }

    /// Puts the words back, or says why they are missing. `lines` stays empty for the call list, which has none.
    pub fn open_into(
        &self,
        opener: &mut Opener,
        call: &mut CallSnapshot,
        lines: Option<&mut Vec<CallTranscriptLine>>,
    ) {
        let call_id = call.call_id.clone();
        let mut open = |sealed: &Option<SealedText>, name: &str| {
            sealed
                .as_ref()
                .map(|sealed| opener.open(sealed, &part(&call_id, name)))
                .transpose()
        };
        let mut read = || -> Result<_, CallTextLock> {
            let asked = open(&self.asked, "asked")?;
            let summary = open(&self.summary, "summary")?;
            let said = match lines.is_some() {
                true => open(&self.lines, "lines")?,
                false => None,
            };
            let damaged = |_| CallTextLock::OtherVault;
            let asked: Asked = asked
                .map(|asked| serde_json::from_str(&asked))
                .transpose()
                .map_err(damaged)?
                .unwrap_or_default();
            let said: Vec<CallTranscriptLine> = said
                .map(|said| serde_json::from_str(&said))
                .transpose()
                .map_err(damaged)?
                .unwrap_or_default();
            Ok((asked, summary, said))
        };
        match read() {
            Ok((asked, summary, said)) => {
                if let CallHandler::Agent { instruction, .. } = &mut call.handler {
                    *instruction = asked.handler;
                }
                call.audit.instruction = asked.instruction;
                call.audit.guidance = asked.guidance;
                call.audit.summary = summary;
                if let Some(lines) = lines {
                    *lines = said;
                }
            }
            Err(lock) => call.text_locked = Some(lock),
        }
    }
}

/// The body of a call's notice as the Inbox keeps it.
pub fn seal_notice(public_key: &str, card_id: &str, body: &str) -> Result<String, DaemonError> {
    encode(&SealedText::seal(
        public_key,
        &format!("notice:{card_id}"),
        body,
    )?)
}

/// The words of the notices, or what the person can do to read them.
pub fn open_notices(
    lock: &TextLock,
    sealed: &BTreeMap<String, String>,
    notices: &mut [person_inbox::StoredNotice],
) {
    if sealed.is_empty() {
        return;
    }
    let mut opener = lock.opener();
    for notice in notices {
        let Some(body) = sealed.get(&notice.card_id) else {
            continue;
        };
        let opened = serde_json::from_str::<SealedText>(body)
            .map_err(|_| CallTextLock::OtherVault)
            .and_then(|body| opener.open(&body, &format!("notice:{}", notice.card_id)));
        notice.body = Some(opened.unwrap_or_else(|lock| locked_words(lock).to_owned()));
    }
}

/// What stands where the words of a call would, in the registered words (`docs/runtime-card-types.json`).
pub fn locked_words(lock: CallTextLock) -> &'static str {
    let key = match lock {
        CallTextLock::Vault => "call_text_locked_body",
        CallTextLock::OtherVault => "call_text_other_vault_body",
    };
    crate::session::runtime_card_copy("notify_person_notice_origin_agent", key).unwrap_or_default()
}

impl DurableKernelStateStore {
    pub fn text_public_key(&self) -> Option<String> {
        self.text_lock.public_key()
    }

    pub fn set_text_keys(&self, keys: TextKeys) {
        if let Ok(mut slot) = self.text_lock.keys.write() {
            *slot = Some(keys);
        }
    }

    /// Whether there are calls or text messages.
    pub fn holds_private_texts(&self) -> Result<bool, DaemonError> {
        self.lock_connection("calls.any")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM durable_calls) OR EXISTS(SELECT 1 FROM sms_messages)",
                [],
                |row| row.get(0),
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "calls.any",
                message: error.to_string(),
            })
    }

    /// Writes to this key from now on, and locks what is still readable in the file.
    pub fn lock_texts_with(&self, public_key: &str) -> Result<(), DaemonError> {
        let write_to = |key: Option<String>| {
            let mut current = self
                .text_lock
                .public_key
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::replace(&mut *current, key)
        };
        let before = write_to(Some(public_key.to_owned()));
        self.writer
            .execute(DurableWriteOperation::Call(super::calls::CallWrite::Lock {
                public_key: public_key.to_owned(),
            }))
            // The next call or unlock tries again; a key that the file does not have would say that all is locked.
            .inspect_err(|_| drop(write_to(before)))
            .map(|_| ())
    }
}

impl DurableKernelStateStore {
    /// See [`rewrite_file`]; it does nothing when it is not due.
    pub fn rewrite_after_locking(&self) -> Result<(), DaemonError> {
        self.writer
            .execute(DurableWriteOperation::Call(
                super::calls::CallWrite::Rewrite,
            ))
            .map(|_| ())
    }
}

pub fn failed(error: DaemonError) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}

/// Locks every call, call notice and read text message that an older kernel, or this one before the Vault was open,
/// left readable.
pub fn lock_stored(tx: &Transaction<'_>, public_key: &str) -> rusqlite::Result<u64> {
    tx.execute(
        "INSERT INTO durable_text_key (id, public_key) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET public_key = excluded.public_key",
        params![public_key],
    )?;
    let readable = tx
        .prepare("SELECT call_id, snapshot_json, transcript_json FROM durable_calls WHERE sealed_json IS NULL")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
    let mut locked = 0;
    for (call_id, snapshot, transcript) in readable {
        // A row of a newer kernel stays as it is; the call list already leaves it out.
        let (Ok(mut call), Ok(mut lines)) = (
            serde_json::from_str::<CallSnapshot>(&snapshot),
            serde_json::from_str::<Vec<CallTranscriptLine>>(&transcript),
        ) else {
            continue;
        };
        if let Some((ended_at_ms, summary)) = call.ended_at_ms.zip(call.audit.summary.as_deref()) {
            person_inbox::adopt_old_summary(tx, &call_id, ended_at_ms, summary.trim())?;
        }
        let sealed = seal_call(public_key, &mut call, &mut lines).map_err(failed)?;
        let end_cause = call.end_cause.take().map(CallEndCause::code);
        tx.execute(
            "UPDATE durable_calls SET snapshot_json = ?2, transcript_json = '[]', sealed_json = ?3,
                 end_cause = COALESCE(end_cause, ?4)
             WHERE call_id = ?1",
            params![
                call_id,
                encode(&call).map_err(failed)?,
                encode(&sealed).map_err(failed)?,
                end_cause
            ],
        )?;
        locked += 1;
    }
    for (card_id, body) in person_inbox::readable_call_notices(tx)? {
        let sealed = seal_notice(public_key, &card_id, &body).map_err(failed)?;
        person_inbox::keep_sealed_body(tx, &card_id, Some(&sealed))?;
        locked += 1;
    }
    locked += message_lock::lock_read(tx, None)?;
    if locked > 0 {
        tx.execute("UPDATE durable_text_key SET rewrite = 1 WHERE id = 1", [])?;
    }
    Ok(locked)
}

/// Above this the file is not written anew: such a kernel is no phone, and its writes would wait too long.
const REWRITE_UP_TO_BYTES: i64 = 512 * 1024 * 1024;

/// The free space of the file still holds earlier versions of the texts, from the time before anything was locked.
/// Writing the file anew leaves them out; needed once, after texts were locked.
pub fn rewrite_file(connection: &Connection) {
    let rewrite = || -> rusqlite::Result<Option<i64>> {
        let due: Option<bool> = connection
            .query_row(
                "SELECT rewrite FROM durable_text_key WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if due != Some(true) {
            return Ok(None);
        }
        let bytes: i64 = connection.query_row(
            "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
            [],
            |row| row.get(0),
        )?;
        if bytes <= REWRITE_UP_TO_BYTES {
            connection.execute_batch("VACUUM;")?;
        }
        connection.execute("UPDATE durable_text_key SET rewrite = 0 WHERE id = 1", [])?;
        Ok(Some(bytes))
    };
    let started = std::time::Instant::now();
    let result = rewrite();
    if !matches!(result, Ok(None)) {
        crate::logging::info_with_fields(
            "calls.text_lock",
            "locked the texts of earlier calls and messages",
            serde_json::json!({
                "file_bytes": result.as_ref().ok().copied().flatten(),
                "rewritten": result.as_ref().is_ok_and(|bytes| *bytes <= Some(REWRITE_UP_TO_BYTES)),
                "took_ms": started.elapsed().as_millis() as u64,
                "error": result.err().map(|error| error.to_string()),
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::StoredNotice;
    use crate::local::{
        CallAudioRoute, CallDirection, CallEndReason, CallState, CallTranscriptSpeaker,
    };
    use crate::transport::relay_crypto;
    use std::sync::Mutex;
    use zeroize::Zeroizing;

    const ENDED_AT_MS: u64 = 1_900_000_000_000;

    fn agent_call(call_id: &str) -> CallSnapshot {
        CallSnapshot {
            call_id: call_id.into(),
            direction: CallDirection::Incoming,
            number: Some("+12025550123".into()),
            contact_name: Some("Mia".into()),
            state: CallState::Ended {
                reason: CallEndReason::RemoteEnded,
            },
            handler: CallHandler::Agent {
                session_id: "room".into(),
                agent_id: "call-agent".into(),
                instruction: "SECRETWORD take a message".into(),
            },
            audio: CallAudioRoute::default(),
            audio_owner: None,
            started_at_ms: ENDED_AT_MS - 60_000,
            answered_at_ms: Some(ENDED_AT_MS - 50_000),
            ended_at_ms: Some(ENDED_AT_MS),
            audit: serde_json::from_value(serde_json::json!({
                "instruction": "SECRETWORD take a message",
                "voice_mode": "none",
                "voice_services": [],
                "disclosure_played": true,
                "tools_used": [],
                "summary": "SECRETWORD she comes on Friday",
                "audio_kept": false,
                "guidance": ["SECRETWORD ask for the time"],
            }))
            .unwrap(),
            agent_unavailable: None,
            text_locked: None,
            end_cause: None,
        }
    }

    fn lines() -> Vec<CallTranscriptLine> {
        vec![CallTranscriptLine {
            seq: 1,
            at_ms: ENDED_AT_MS - 40_000,
            speaker: CallTranscriptSpeaker::Caller,
            text: "SECRETWORD I come on Friday".into(),
            is_final: true,
        }]
    }

    fn notice(card_id: &str) -> StoredNotice {
        StoredNotice {
            card_id: card_id.into(),
            owner_user_id: "owner".into(),
            session_id: "room".into(),
            agent_id: "call-agent".into(),
            title: "Call with Mia, 1 min".into(),
            body: Some("SECRETWORD she comes on Friday".into()),
            link: None,
            priority: Default::default(),
            created_at_ms: ENDED_AT_MS + 1_000,
            read: false,
            seen_at_ms: None,
            folded: 0,
        }
    }

    fn holds_words(directory: &std::path::Path) -> bool {
        ["state.sqlite3", "state.sqlite3-wal"].iter().any(|file| {
            std::fs::read(directory.join(file))
                .is_ok_and(|bytes| bytes.windows(10).any(|part| part == b"SECRETWORD"))
        })
    }

    fn body(store: &DurableKernelStateStore) -> Vec<Option<String>> {
        store
            .person_inbox_state("owner", ENDED_AT_MS + 2_000)
            .unwrap()
            .notices
            .into_iter()
            .map(|notice| notice.body)
            .collect()
    }

    /// The Inbox of a kernel from before the lock works on after the update.
    #[test]
    fn row_1802_an_older_inbox_gets_its_place_for_locked_words() {
        let dir = crate::test_support::TestWorktree::new("inbox-before-the-lock");
        let path = dir.path().join("state.sqlite3");
        let store = DurableKernelStateStore::open(path.clone()).unwrap();
        store
            .record_person_notice(notice("call_notice_call-old:1"))
            .unwrap();
        drop(store);
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("ALTER TABLE person_inbox_notices DROP COLUMN sealed_body;")
            .unwrap();
        let store = DurableKernelStateStore::open(path).unwrap();
        assert_eq!(body(&store), [notice("call_notice_call-old:1").body]);
        for lock in [CallTextLock::Vault, CallTextLock::OtherVault] {
            assert!(!locked_words(lock).is_empty(), "{lock:?} has no words");
        }
    }

    #[test]
    fn row_1802_the_words_of_calls_are_locked_in_the_file_and_open_with_the_vault() {
        let dir = crate::test_support::TestWorktree::new("calls-text-lock");
        let path = dir.path().join("state.sqlite3");
        let private_key = relay_crypto::generate_private_key_base64();
        let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
        let vault = Arc::new(Mutex::new(TextKey::Open(Zeroizing::new(private_key))));
        let open = |store: &DurableKernelStateStore| {
            let vault = vault.clone();
            store.set_text_keys(Arc::new(move |_: &str| vault.lock().unwrap().clone()));
        };
        let store = DurableKernelStateStore::open(path.clone()).unwrap();
        open(&store);

        // Before the Vault was ever open a call is kept as before, with its summary card, also an older kernel's.
        let old = agent_call("call-old");
        for _ in 0..20 {
            store.save_call(&old, &lines()).unwrap();
        }
        let old_card = format!("notice_{}_ab", ENDED_AT_MS + 1_000);
        store.record_person_notice(notice(&old_card)).unwrap();
        assert!(holds_words(dir.path()));

        store.lock_texts_with(&public_key).unwrap();
        store.rewrite_after_locking().unwrap();
        assert!(!holds_words(dir.path()), "an old call is still readable");
        assert_eq!(
            store.call("call-old").unwrap(),
            Some((old.clone(), lines()))
        );
        assert_eq!(body(&store), [notice(&old_card).body]);

        // A new call never touches the file readable.
        let call = agent_call("call-new");
        store.save_call(&call, &lines()).unwrap();
        store
            .record_person_notice(notice("call_notice_call-new:1"))
            .unwrap();
        assert!(!holds_words(dir.path()));
        assert_eq!(
            store.call("call-new").unwrap(),
            Some((call.clone(), lines()))
        );
        assert_eq!(store.call_history(None, 10).unwrap().len(), 2);
        assert!(store.call_history(None, 10).unwrap().iter().all(|call| call
            .audit
            .summary
            .is_some()
            && call.text_locked.is_none()));

        let opened = std::mem::replace(&mut *vault.lock().unwrap(), TextKey::VaultClosed);
        let (closed, no_lines) = store.call("call-new").unwrap().unwrap();
        assert_eq!(closed.text_locked, Some(CallTextLock::Vault));
        assert_eq!(closed.contact_name.as_deref(), Some("Mia"));
        assert!(no_lines.is_empty());
        assert!(!serde_json::to_string(&closed)
            .unwrap()
            .contains("SECRETWORD"));
        assert_eq!(
            body(&store),
            vec![Some(locked_words(CallTextLock::Vault).to_owned()); 2]
        );
        // The agent adds its summary while the Vault is closed: nothing else of the call is lost.
        let mut late = closed;
        late.audit.summary = Some("SECRETWORD a later summary".into());
        store.save_call(&late, &[]).unwrap();
        assert!(!holds_words(dir.path()));

        *vault.lock().unwrap() = TextKey::Missing;
        let (other, _) = store.call("call-new").unwrap().unwrap();
        assert_eq!(other.text_locked, Some(CallTextLock::OtherVault));

        // After a restart it still writes locked, and reads with the open Vault.
        drop(store);
        *vault.lock().unwrap() = opened;
        let store = DurableKernelStateStore::open(path).unwrap();
        assert_eq!(store.text_public_key(), Some(public_key));
        let (unasked, _) = store.call("call-new").unwrap().unwrap();
        assert_eq!(
            unasked.text_locked,
            Some(CallTextLock::Vault),
            "no Vault yet"
        );
        open(&store);
        let mut expected = call;
        expected.audit.summary = Some("SECRETWORD a later summary".into());
        assert_eq!(store.call("call-new").unwrap(), Some((expected, lines())));

        // The older kernel's card now belongs to its call and goes with it.
        store.delete_call("call-old", Vec::new()).unwrap();
        assert_eq!(body(&store).len(), 1);
    }
}
