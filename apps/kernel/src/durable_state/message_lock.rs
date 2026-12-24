//! Row 1968: a text message stays readable in this file until it was read, also after a restart with the Vault closed.
//! From then on its words lie here only locked, like those of a call (see `text_lock`). Locking takes the open half of
//! the key, so it does not wait for the Vault. A text this kernel sent counts as read.
use std::collections::BTreeSet;

use rusqlite::{params, Transaction};

use super::messages::{preview_snippet, recompute_thread};
use super::person_inbox;
use super::text_lock::{encode, failed, public_key_in, Opener, TextLock};
use crate::local::{CallTextLock, SmsMessageRecord, SmsThreadSummary};
use crate::secret::private_text::SealedText;

fn about(message_id: &str) -> String {
    format!("message:{message_id}")
}

/// The locked words as the row keeps them, or `None` before the Vault was ever open.
pub(super) fn seal(
    tx: &Transaction<'_>,
    message_id: &str,
    body: &str,
) -> rusqlite::Result<Option<String>> {
    let Some(public_key) = public_key_in(tx)? else {
        return Ok(None);
    };
    SealedText::seal(&public_key, &about(message_id), body)
        .and_then(|sealed| encode(&sealed))
        .map(Some)
        .map_err(failed)
}

/// Locks what was read or sent and is still readable: in one conversation, or everywhere.
pub(super) fn lock_read(
    tx: &Transaction<'_>,
    conversation: Option<(&str, &str)>,
) -> rusqlite::Result<u64> {
    let (owner, thread) = conversation.unzip();
    let readable = tx
        .prepare(
            "SELECT message_id, owner_user_id, thread_id, body FROM sms_messages
             WHERE sealed_body IS NULL AND (direction = 'outbound' OR read_at_ms IS NOT NULL)
               AND (?1 IS NULL OR (owner_user_id = ?1 AND thread_id = ?2))",
        )?
        .query_map(params![owner, thread], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<Vec<(String, String, String, String)>>>()?;
    let mut locked = 0;
    let mut conversations = BTreeSet::new();
    for (message_id, owner, thread, body) in readable {
        let Some(sealed) = seal(tx, &message_id, &body)? else {
            break;
        };
        tx.execute(
            "UPDATE sms_messages SET body = '', sealed_body = ?2 WHERE message_id = ?1",
            params![message_id, sealed],
        )?;
        conversations.insert((owner, thread));
        locked += 1;
    }
    if conversation.is_none() && public_key_in(tx)?.is_some() {
        // An older kernel left a card that was put away as it was, also after its text was read or deleted.
        locked += tx.execute(
            "UPDATE person_inbox_notices SET body = NULL
             WHERE card_id GLOB 'sms:*' AND body IS NOT NULL AND NOT EXISTS (
                 SELECT 1 FROM sms_threads t WHERE t.unread_count > 0
                   AND card_id = 'sms:' || t.owner_user_id || ':' || t.thread_id)",
            [],
        )? as u64;
    }
    for (owner, thread) in &conversations {
        repeat_what_is_left(tx, owner, thread)?;
    }
    Ok(locked)
}

/// The list of conversations and the notice repeat the words of a text: after it was read or deleted they show what is
/// left, or nothing.
pub(super) fn repeat_what_is_left(
    tx: &Transaction<'_>,
    owner_user_id: &str,
    thread_id: &str,
) -> rusqlite::Result<()> {
    recompute_thread(tx, owner_user_id, thread_id, None)?;
    show_newest_unread(tx, owner_user_id, thread_id)
}

/// A conversation's notice holds the words of its newest unread text and of no other, also one that was put away.
fn show_newest_unread(
    tx: &Transaction<'_>,
    owner_user_id: &str,
    thread_id: &str,
) -> rusqlite::Result<()> {
    let newest = tx
        .prepare(
            "SELECT body FROM sms_messages
             WHERE owner_user_id = ?1 AND thread_id = ?2 AND direction = 'inbound' AND read_at_ms IS NULL
             ORDER BY timestamp_ms DESC, seq DESC LIMIT 1",
        )?
        .query_map(params![owner_user_id, thread_id], |row| {
            row.get::<_, String>(0)
        })?
        .next()
        .transpose()?;
    tx.execute(
        "UPDATE person_inbox_notices SET body = ?3 WHERE owner_user_id = ?1 AND card_id = ?2",
        params![
            owner_user_id,
            person_inbox::sms_card_id(owner_user_id, thread_id),
            newest.map(|body| preview_snippet(&body)),
        ],
    )
    .map(|_| ())
}

fn open(opener: &mut Opener, message_id: &str, sealed: &str) -> Result<String, CallTextLock> {
    serde_json::from_str::<SealedText>(sealed)
        .map_err(|_| CallTextLock::OtherVault)
        .and_then(|sealed| opener.open(&sealed, &about(message_id)))
}

/// Puts the words back, or says why they are missing. The database is free again by then: this asks the Vault.
pub(super) fn open_messages(
    lock: &TextLock,
    stored: Vec<(SmsMessageRecord, Option<String>)>,
) -> Vec<SmsMessageRecord> {
    let mut opener = lock.opener();
    stored
        .into_iter()
        .map(|(mut message, sealed)| {
            match sealed.map(|sealed| open(&mut opener, &message.message_id, &sealed)) {
                Some(Ok(body)) => message.body = body,
                Some(Err(lock)) => message.text_locked = Some(lock),
                None => {}
            }
            message
        })
        .collect()
}

/// The same for the list, whose rows show the newest text: its id and its locked words.
pub(super) fn open_previews(
    lock: &TextLock,
    stored: Vec<(SmsThreadSummary, Option<(String, String)>)>,
) -> Vec<SmsThreadSummary> {
    let mut opener = lock.opener();
    stored
        .into_iter()
        .map(|(mut thread, newest)| {
            match newest.map(|(message_id, sealed)| open(&mut opener, &message_id, &sealed)) {
                Some(Ok(body)) => thread.last_message_preview = preview_snippet(&body),
                Some(Err(lock)) => thread.text_locked = Some(lock),
                None => {}
            }
            thread
        })
        .collect()
}

/// A stored text of the same sender and second: its id, its readable words, its locked words, and whether the modem
/// gives it the same path now as then.
pub(super) type StoredText = (String, String, Option<String>, bool);

/// Whether one of these stored texts is `body`. Behind a closed Vault only the length can be compared, so the modem's
/// path must be the same as well: a text taken for a known one is deleted from the SIM, and shown twice is better than lost.
pub(super) fn is_among(lock: &TextLock, stored: &[StoredText], body: &str) -> bool {
    let mut opener = lock.opener();
    stored
        .iter()
        .any(|(message_id, readable, sealed, same_path)| match sealed {
            None => readable == body,
            Some(sealed) => match open(&mut opener, message_id, sealed) {
                Ok(words) => words == body,
                Err(_) => {
                    *same_path
                        && serde_json::from_str::<SealedText>(sealed)
                            .is_ok_and(|sealed| sealed.has_length_of(body))
                }
            },
        })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use zeroize::Zeroizing;

    use crate::durable_state::messages::StoredSmsRecord;
    use crate::durable_state::{sms_card_id, DurableKernelStateStore, StoredNotice};
    use crate::local::{CallTextLock, SmsDeliveryState, SmsDirection, SmsSenderKind};
    use crate::secret::private_text::TextKey;
    use crate::transport::relay_crypto;

    const NOW_MS: u64 = 1_900_000_000_000;

    fn text(id: &str, thread: &str, body: &str, direction: SmsDirection) -> StoredSmsRecord {
        let sent = direction == SmsDirection::Outbound;
        StoredSmsRecord {
            message_id: id.into(),
            thread_id: thread.into(),
            owner_user_id: "owner".into(),
            peer: "+15550001".into(),
            can_reply: true,
            direction,
            state: match sent {
                true => SmsDeliveryState::Sent,
                false => SmsDeliveryState::Received,
            },
            body: body.into(),
            timestamp_ms: NOW_MS,
            read_at_ms: sent.then_some(NOW_MS),
            sent_by: match sent {
                true => SmsSenderKind::Person,
                false => SmsSenderKind::Peer,
            },
            agent_id: None,
            session_id: None,
            modem_sms_path: Some("/sms/1".into()),
            error_code: None,
            error_message: None,
        }
    }

    fn inbound(id: &str, thread: &str, body: &str) -> StoredSmsRecord {
        text(id, thread, body, SmsDirection::Inbound)
    }

    fn arrive(store: &DurableKernelStateStore, record: StoredSmsRecord) {
        let notice = StoredNotice {
            card_id: sms_card_id("owner", &record.thread_id),
            owner_user_id: "owner".into(),
            session_id: String::new(),
            agent_id: format!("sms:{}", record.thread_id),
            title: "Message from Mia".into(),
            body: Some(record.body.clone()),
            link: None,
            priority: Default::default(),
            created_at_ms: NOW_MS,
            read: false,
            seen_at_ms: None,
            folded: 0,
        };
        store.record_sms_message(record).unwrap();
        store.replace_person_notice(notice).unwrap();
    }

    fn body(store: &DurableKernelStateStore, id: &str) -> Result<String, CallTextLock> {
        let message = store.get_sms_message("owner", id).unwrap().unwrap();
        match message.text_locked {
            Some(lock) => {
                assert_eq!(message.body, "", "a locked text shows nothing");
                Err(lock)
            }
            None => Ok(message.body),
        }
    }

    fn notice(store: &DurableKernelStateStore, thread: &str) -> Option<String> {
        store
            .person_inbox_all_notices("owner", NOW_MS + 1)
            .unwrap()
            .into_iter()
            .find(|notice| notice.card_id == sms_card_id("owner", thread))?
            .body
    }

    fn holds(directory: &Path, words: &str) -> bool {
        ["state.sqlite3", "state.sqlite3-wal"].iter().any(|file| {
            std::fs::read(directory.join(file)).is_ok_and(|bytes| {
                bytes
                    .windows(words.len())
                    .any(|part| part == words.as_bytes())
            })
        })
    }

    struct Rig {
        dir: crate::test_support::TestWorktree,
        public_key: String,
        open: TextKey,
        vault: Arc<Mutex<TextKey>>,
    }

    impl Rig {
        fn new(name: &str) -> Self {
            let private_key = relay_crypto::generate_private_key_base64();
            Self {
                dir: crate::test_support::TestWorktree::new(name),
                public_key: relay_crypto::public_key_from_private_key_base64(&private_key).unwrap(),
                open: TextKey::Open(Zeroizing::new(private_key)),
                vault: Arc::new(Mutex::new(TextKey::VaultClosed)),
            }
        }

        /// A start of the kernel, with the Vault as it is now.
        fn start(&self) -> DurableKernelStateStore {
            let store =
                DurableKernelStateStore::open(self.dir.path().join("state.sqlite3")).unwrap();
            let vault = self.vault.clone();
            store.set_text_keys(Arc::new(move |_: &str| vault.lock().unwrap().clone()));
            store
        }

        fn set_vault(&self, key: TextKey) {
            *self.vault.lock().unwrap() = key;
        }

        fn holds(&self, words: &str) -> bool {
            holds(self.dir.path(), words)
        }
    }

    #[test]
    fn row_1968_a_text_is_readable_until_it_was_read_also_after_a_restart_with_the_vault_closed() {
        let rig = Rig::new("message-lock-restart");
        rig.start().lock_texts_with(&rig.public_key).unwrap();

        // It arrives, the kernel restarts, the Vault stays closed: it can be read, also in its notice.
        let store = rig.start();
        arrive(&store, inbound("new", "mia", "SECRETWORD come at six"));
        drop(store);
        let store = rig.start();
        assert_eq!(body(&store, "new").unwrap(), "SECRETWORD come at six");
        assert_eq!(
            notice(&store, "mia").as_deref(),
            Some("SECRETWORD come at six")
        );
        let thread = store.find_sms_thread("owner", "mia").unwrap().unwrap();
        assert_eq!(thread.last_message_preview, "SECRETWORD come at six");
        assert_eq!((thread.unread_count, thread.text_locked), (1, None));

        // It is read, the kernel restarts, the Vault stays closed: it cannot be read, and is not in the file.
        store
            .mark_sms_thread_read("owner", "mia", None, NOW_MS + 1)
            .unwrap();
        assert!(!rig.holds("SECRETWORD"), "a read text is still in the file");
        drop(store);
        let store = rig.start();
        assert!(!rig.holds("SECRETWORD"));
        assert_eq!(body(&store, "new"), Err(CallTextLock::Vault));
        assert_eq!(notice(&store, "mia"), None);
        let threads = store.list_sms_threads("owner", 10, None).unwrap();
        assert_eq!(threads[0].last_message_preview, "");
        assert_eq!(threads[0].text_locked, Some(CallTextLock::Vault));
        assert_eq!(
            (threads[0].peer.as_str(), threads[0].last_message_at_ms),
            ("+15550001", NOW_MS),
            "who wrote and when stays"
        );

        rig.set_vault(rig.open.clone());
        assert_eq!(body(&store, "new").unwrap(), "SECRETWORD come at six");
        let threads = store.list_sms_threads("owner", 10, None).unwrap();
        assert_eq!(threads[0].last_message_preview, "SECRETWORD come at six");
        rig.set_vault(TextKey::Missing);
        assert_eq!(body(&store, "new"), Err(CallTextLock::OtherVault));
    }

    #[test]
    fn row_1968_only_what_was_read_or_sent_is_locked() {
        let rig = Rig::new("message-lock-part");
        let store = rig.start();
        store.lock_texts_with(&rig.public_key).unwrap();
        // A sent text never lies in the file readable, and its writer still gets the words back.
        let sent = store
            .record_sms_message(text("sent", "mia", "SENTWORDS", SmsDirection::Outbound))
            .unwrap();
        assert_eq!((sent.body.as_str(), sent.text_locked), ("SENTWORDS", None));
        assert!(!rig.holds("SENTWORDS"));
        assert_eq!(body(&store, "sent"), Err(CallTextLock::Vault));

        arrive(&store, inbound("first", "mia", "FIRSTWORDS"));
        let first = store.get_sms_message("owner", "first").unwrap().unwrap();
        arrive(&store, inbound("second", "mia", "SECONDWORDS"));
        store
            .mark_sms_thread_read("owner", "mia", Some(first.seq), NOW_MS + 1)
            .unwrap();
        assert!(!rig.holds("FIRSTWORDS") && rig.holds("SECONDWORDS"));
        assert_eq!(body(&store, "first"), Err(CallTextLock::Vault));
        assert_eq!(body(&store, "second").unwrap(), "SECONDWORDS");
        assert_eq!(notice(&store, "mia").as_deref(), Some("SECONDWORDS"));

        // The modem names a text again that was read long ago: known, also behind the closed Vault.
        let known_at = |path: &str, body: &str| {
            store
                .has_received_sms("owner", "mia", NOW_MS, body, path)
                .unwrap()
        };
        let known = |body: &str| known_at("/sms/1", body);
        assert!(known("FIRSTWORDS") && known("SECONDWORDS"));
        assert!(!known("another text"));
        // The modem started anew and numbers its texts anew: a locked text that only has the same length is not taken for
        // the same, because a known text is deleted from the SIM.
        assert!(!known_at("/sms/9", "OTHERWORDS") && known_at("/sms/9", "SECONDWORDS"));
        rig.set_vault(rig.open.clone());
        assert!(known("FIRSTWORDS") && !known("OTHERWORDS"));
        assert!(known_at("/sms/9", "FIRSTWORDS") && !known_at("/sms/9", "OTHERWORDS"));
    }

    #[test]
    fn row_1968_a_deleted_unread_text_leaves_nothing_also_in_a_notice_that_was_put_away() {
        let rig = Rig::new("message-lock-delete");
        let store = rig.start();
        store.lock_texts_with(&rig.public_key).unwrap();
        for id in ["one", "two"] {
            arrive(&store, inbound(id, "mia", &format!("GONEWORDS {id}")));
        }
        store
            .set_person_inbox_card_state(
                "owner",
                vec![sms_card_id("owner", "mia")],
                crate::local::InboxCardChange::Dismiss {},
                NOW_MS + 1,
            )
            .unwrap();
        store.delete_sms_message("owner", "two").unwrap();
        assert!(!rig.holds("GONEWORDS two"));
        assert_eq!(notice(&store, "mia").as_deref(), Some("GONEWORDS one"));
        store.delete_sms_thread("owner", "mia").unwrap();
        assert!(!rig.holds("GONEWORDS"), "a deleted text is still there");
        assert!(store.find_sms_thread("owner", "mia").unwrap().is_none());
        drop(store);
        rig.start();
        assert!(!rig.holds("GONEWORDS"));
        let logged = rig.start().load_events_after(0).unwrap();
        assert!(logged
            .iter()
            .all(|event| !event.payload.to_string().contains("+15550001")));
    }

    /// Texts from before the Vault was first open: the read ones are locked then, the unread ones when they are read.
    #[test]
    fn row_1968_older_texts_are_locked_when_the_vault_is_first_open() {
        let rig = Rig::new("message-lock-older");
        let store = rig.start();
        arrive(&store, inbound("read", "mia", "OLDWORDS"));
        arrive(&store, inbound("unread", "tom", "NEWWORDS"));
        store
            .mark_sms_thread_read("owner", "mia", None, NOW_MS + 1)
            .unwrap();
        assert_eq!(body(&store, "read").unwrap(), "OLDWORDS");
        assert!(store.holds_private_texts().unwrap());

        store.lock_texts_with(&rig.public_key).unwrap();
        store.rewrite_after_locking().unwrap();
        assert!(!rig.holds("OLDWORDS") && rig.holds("NEWWORDS"));
        assert_eq!(body(&store, "read"), Err(CallTextLock::Vault));
        assert_eq!(body(&store, "unread").unwrap(), "NEWWORDS");
        assert_eq!(notice(&store, "tom").as_deref(), Some("NEWWORDS"));
        rig.set_vault(rig.open.clone());
        assert_eq!(body(&store, "read").unwrap(), "OLDWORDS");
    }
}
