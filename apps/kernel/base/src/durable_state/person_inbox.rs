//! The person's Inbox state on this kernel (docs/NOTIFICATION_CENTER_PLAN.md sections 4.1 and
//! 4.4): the for-your-information cards agents send, and the read, snooze and mute choices, so
//! they follow the person to every client. Needs-you cards are the Rooms' interactions and are
//! not stored here.
use super::{text_lock, DurableKernelStateStore};
use crate::error::DaemonError;
use crate::local::{AppNotificationRule, InboxCardChange, PersonInboxOrigin, PersonInboxPriority};
use rusqlite::{params, Connection, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const NOTICE: &str = "person_inbox.notice";
pub const REPLACE_NOTICE: &str = "person_inbox.notice_replaced";
const REMOVE_NOTICE: &str = "person_inbox.notice_removed";
const WORKFLOW_START_REFUSED: &str = "person_inbox.workflow_start_refused";
const WORKFLOW_STARTED: &str = "person_inbox.workflow_started";
pub const WORKFLOW_START_NOTICE_PREFIX: &str = "workflow-start:";
pub const WORKFLOW_RELINK_ORIGIN: &str = "kernel";
/// Origin prefix of the notices the kernel raises from the connected service's machine events.
pub const CLOUD_MACHINE_NOTICE_PREFIX: &str = "cloud-machine:";
/// Origin prefix of account-level person-set usage alerts (row 537).
pub const USAGE_ALERT_ACCOUNT_PREFIX: &str = "usage-alert-account:";
/// Origin prefix of the notices the kernel raises while a condition of its own machine lasts.
pub const DEVICE_NOTICE_PREFIX: &str = "device:";
// These cards are removed by an explicit resolution, even when read. Keep them out
// of both the age cutoff and the per-owner count of ordinary notices.
const DEVICE_NOTICE_PATTERN: &str = "device:*";
/// Origin prefix of the notices the kernel raises from what its presence source tells (row 682).
pub const KERNEL_PRESENCE_NOTICE_PREFIX: &str = "kernel-presence:";
/// Origin prefix of the notices about devices the person signed in with their phone (row 1926).
pub const PHONE_SIGN_IN_NOTICE_PREFIX: &str = "phone-sign-in:";
/// Origin prefix of the notice that a virtual computer of this kernel was updated.
pub const SLICE_UPDATED_NOTICE_PREFIX: &str = "slice-updated:";
/// Origin prefix of FYI notices posted by installed Chariox Apps (`host.notify_person`, Row 1403).
pub const APP_NOTIFY_NOTICE_PREFIX: &str = "app-notify:";
const WORKFLOW_START_NOTICE_PATTERN: &str = "workflow-start:*";
/// The locked words of a call's notice on their way to its row; the log does not keep them.
pub const SEALED_BODY: &str = "sealed_body";
const CARD_STATE: &str = "person_inbox.card_state";
const MUTE: &str = "person_inbox.mute";
const APP_RULE: &str = "person_inbox.app_rule";
const REMOVE_NOTICE_PREFIX: &str = "person_inbox.notice_prefix_removed";
/// Origin prefix of Phone missed-call App notifications (row 1225).
pub const PHONE_NOTICE_PREFIX: &str = "phone:";
/// The card id of the notice the kernel writes after an agent's call: `call_notice_{call id}:{random}`. Its body is
/// what was said and agreed, which another agent gets only when the person asked (row 1936).
pub const CALL_SUMMARY_NOTICE_PREFIX: &str = "call_notice_";
/// Origin prefix of generic installed-App notifications (row 1225, e.g. Mail).
pub const APP_NOTICE_PREFIX: &str = "app:";
/// Origin prefix of the notices about an incoming text (row 1039).
pub const SMS_NOTICE_PREFIX: &str = "sms:";

/// The one notice of a conversation.
pub fn sms_card_id(owner_user_id: &str, thread_id: &str) -> String {
    format!("{SMS_NOTICE_PREFIX}{owner_user_id}:{thread_id}")
}

const SMS_NOTICE_PATTERN: &str = "sms:*";
/// In the stored link of an SMS notice, before the id of the text the notice is about.
pub const SMS_NOTICE_TEXT_ID: char = '#';
const PHONE_NOTICE_PATTERN: &str = "phone:*";
const APP_NOTICE_PATTERN: &str = "app:*";
/// The kernel's own requests about a provider account's sign-in. They leave when the account no
/// longer needs one, so a dismissed one is remembered for as long as its reason lasts.
const PROVIDER_ACCOUNT_NOTICE_PATTERN: &str = "provider-account:*";

/// Whether an event removes the notice of a conversation or puts another text into it: the one before is over for good.
pub fn changes_sms_notice(kind: &str, card_id: Option<&str>) -> bool {
    [REPLACE_NOTICE, REMOVE_NOTICE].contains(&kind)
        && card_id.is_some_and(|id| id.starts_with(SMS_NOTICE_PREFIX))
}

/// The connected service tells these until the person dismisses them. Forgotten after a look, such a
/// card would come back as new.
const PHONE_SIGN_IN_NOTICE_PATTERN: &str = "phone-sign-in:*";
/// Seen notices leave after 24 hours; unseen notices leave after 7 days (row 1225 / plan 17.2).
pub const SEEN_NOTICE_RETENTION_MS: u64 = 24 * 60 * 60 * 1_000;
/// The kernel's existing retention for unseen notices and finished records (7 days).
pub const RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
/// Per owner; past it the oldest read notice goes first, then the oldest.
const NOTICES_PER_OWNER: i64 = 1_024;
/// An origin may send this many notices in `NOTICE_WINDOW_MS`; the further ones fold into one
/// card flagged Noisy (plan 5.1, 7.6).
pub const NOTICE_RATE_LIMIT: usize = 5;
pub const NOTICE_WINDOW_MS: u64 = 60_000;
/// An older kernel wrote a call's summary under an id with the time only; the agent leaves it soon after the call.
const OLD_SUMMARY_WITHIN_MS: u64 = 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredNotice {
    pub card_id: String,
    pub owner_user_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub title: String,
    pub body: Option<String>,
    pub link: Option<String>,
    pub priority: PersonInboxPriority,
    pub created_at_ms: u64,
    pub read: bool,
    /// When the person first opened the Notification Center while this notice was visible.
    #[serde(default)]
    pub seen_at_ms: Option<u64>,
    /// 0 for one notice; n when this card stands for n notices sent past the rate limit, the
    /// latest one in `title`/`body`/`link`.
    pub folded: u32,
}

impl StoredNotice {
    pub fn is_phone_missed_call(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(PHONE_NOTICE_PREFIX)
    }

    pub fn is_generic_app_notice(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(APP_NOTICE_PREFIX)
    }

    pub fn is_workflow_start_refusal(&self) -> bool {
        self.card_id.starts_with(WORKFLOW_START_NOTICE_PREFIX)
    }

    pub fn is_cloud_machine(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(CLOUD_MACHINE_NOTICE_PREFIX)
    }

    pub fn is_usage_alert_account(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(USAGE_ALERT_ACCOUNT_PREFIX)
    }

    pub fn is_kernel_presence(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(KERNEL_PRESENCE_NOTICE_PREFIX)
    }

    pub fn is_device(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(DEVICE_NOTICE_PREFIX)
    }

    pub fn is_phone_sign_in(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(PHONE_SIGN_IN_NOTICE_PREFIX)
    }

    pub fn is_slice_updated(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(SLICE_UPDATED_NOTICE_PREFIX)
    }

    pub fn is_app_notice(&self) -> bool {
        self.session_id.is_empty() && self.agent_id.starts_with(APP_NOTIFY_NOTICE_PREFIX)
    }

    /// A notice the kernel raised about a machine or a signed-in device, the connected service's
    /// or its own, in the registered words of the Inbox notice card.
    pub fn is_machine_notice(&self) -> bool {
        self.is_cloud_machine()
            || self.is_device()
            || self.is_kernel_presence()
            || self.is_phone_sign_in()
            || self.is_slice_updated()
    }

    pub fn is_workflow_relink(&self) -> bool {
        self.is_workflow_start_refusal() && self.agent_id == WORKFLOW_RELINK_ORIGIN
    }

    /// A notice the kernel itself sent about the whole kernel; no longer projected into the Inbox.
    pub fn is_kernel_notice(&self) -> bool {
        self.session_id == WORKFLOW_RELINK_ORIGIN && self.agent_id == WORKFLOW_RELINK_ORIGIN
    }

    /// A legacy advisory sign-in notice created on fresh account copy (the copy already carries a
    /// working login); only high-priority recovery sign-in notices are real owner actions.
    pub fn is_copied_account_advisory(&self) -> bool {
        self.card_id.starts_with("provider-account:") && self.priority != PersonInboxPriority::High
    }
}

#[derive(Serialize, Deserialize)]
struct CardState {
    owner_user_id: String,
    card_ids: Vec<String>,
    change: InboxCardChange,
    at_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct Mute {
    owner_user_id: String,
    origin: PersonInboxOrigin,
    muted: bool,
}

#[derive(Serialize, Deserialize)]
struct AppRuleWrite {
    owner_user_id: String,
    app_id: String,
    rule: AppNotificationRule,
}

/// One owner's stored Inbox state, as of `now_ms`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PersonInboxState {
    /// Newest first.
    pub notices: Vec<StoredNotice>,
    pub snoozes: BTreeMap<String, u64>,
    pub mutes: Vec<PersonInboxOrigin>,
    pub app_rules: BTreeMap<String, AppNotificationRule>,
}

pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS person_inbox_notices (
            card_id TEXT PRIMARY KEY, owner_user_id TEXT NOT NULL, session_id TEXT NOT NULL,
            agent_id TEXT NOT NULL, title TEXT NOT NULL, body TEXT, link TEXT,
            priority TEXT NOT NULL, created_at_ms INTEGER NOT NULL, read INTEGER NOT NULL,
            folded INTEGER NOT NULL, dismissed INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS person_inbox_notices_owner
            ON person_inbox_notices (owner_user_id, created_at_ms);
        CREATE TABLE IF NOT EXISTS person_inbox_snoozes (
            owner_user_id TEXT NOT NULL, card_id TEXT NOT NULL, until_ms INTEGER NOT NULL,
            PRIMARY KEY (owner_user_id, card_id)
        );
        CREATE TABLE IF NOT EXISTS person_inbox_mutes (
            owner_user_id TEXT NOT NULL, session_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            PRIMARY KEY (owner_user_id, session_id, agent_id)
        );
        CREATE TABLE IF NOT EXISTS person_inbox_app_rules (
            owner_user_id TEXT NOT NULL, app_id TEXT NOT NULL, rule TEXT NOT NULL,
            PRIMARY KEY (owner_user_id, app_id)
        );
        CREATE TRIGGER IF NOT EXISTS person_inbox_session_deleted
        AFTER INSERT ON durable_state_events WHEN NEW.kind = 'session.deleted'
        BEGIN
            DELETE FROM person_inbox_notices WHERE session_id = NEW.subject_id;
            DELETE FROM person_inbox_mutes WHERE session_id = NEW.subject_id;
        END;
        DELETE FROM person_inbox_snoozes
         WHERE card_id IN (
             SELECT card_id FROM person_inbox_notices
             WHERE (card_id GLOB 'provider-account:*' AND priority != 'high')
                OR (session_id = 'kernel' AND agent_id = 'kernel')
         );
        DELETE FROM person_inbox_notices
         WHERE (card_id GLOB 'provider-account:*' AND priority != 'high')
            OR (session_id = 'kernel' AND agent_id = 'kernel');",
    )?;
    let has_dismissed: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('person_inbox_notices') WHERE name = 'dismissed')",
        [],
        |row| row.get(0),
    )?;
    if !has_dismissed {
        connection.execute(
            "ALTER TABLE person_inbox_notices ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    let has_seen_at: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('person_inbox_notices') WHERE name = 'seen_at_ms')",
        [],
        |row| row.get(0),
    )?;
    if !has_seen_at {
        connection.execute(
            "ALTER TABLE person_inbox_notices ADD COLUMN seen_at_ms INTEGER",
            [],
        )?;
    }
    let has_sealed_body: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('person_inbox_notices') WHERE name = 'sealed_body')",
        [],
        |row| row.get(0),
    )?;
    if !has_sealed_body {
        connection.execute(
            "ALTER TABLE person_inbox_notices ADD COLUMN sealed_body TEXT",
            [],
        )?;
    }
    Ok(())
}

pub fn apply_event(tx: &Transaction<'_>, kind: &str, payload: &str) -> rusqlite::Result<()> {
    let decode =
        |error: serde_json::Error| rusqlite::Error::ToSqlConversionFailure(Box::new(error));
    match kind {
        NOTICE | REPLACE_NOTICE | WORKFLOW_START_REFUSED => {
            let notice: StoredNotice = serde_json::from_str(payload).map_err(decode)?;
            if notice.is_kernel_notice() || notice.is_copied_account_advisory() {
                return Ok(());
            }
            let workflow_refusal = kind == WORKFLOW_START_REFUSED;
            let read = if workflow_refusal && !notice.is_workflow_relink() {
                tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM person_inbox_mutes
                     WHERE owner_user_id = ?1 AND session_id = ?2 AND agent_id = ?3)",
                    params![notice.owner_user_id, notice.session_id, notice.agent_id],
                    |row| row.get(0),
                )?
            } else {
                notice.read
            };
            let repeat = if workflow_refusal { 1 } else { notice.folded };
            if repeat > 0 {
                let updated = tx.execute(
                    "UPDATE person_inbox_notices SET folded = min(folded + ?2, 4294967295), title = ?3, body = ?4,
                        link = ?5, created_at_ms = ?6, read = ?7 OR (?9 AND read),
                        priority = CASE WHEN priority = 'high' OR ?8 = 'high' THEN 'high' ELSE 'normal' END,
                        dismissed = 0
                    WHERE card_id = ?1",
                    params![
                        notice.card_id,
                        repeat,
                        notice.title,
                        notice.body,
                        notice.link,
                        notice.created_at_ms as i64,
                        read,
                        priority_text(notice.priority),
                        workflow_refusal,
                    ],
                )?;
                if updated != 0 {
                    return prune(tx, &notice.owner_user_id, notice.created_at_ms);
                }
            }
            tx.execute(
                "INSERT INTO person_inbox_notices (card_id, owner_user_id, session_id,
                    agent_id, title, body, link, priority, created_at_ms, read, folded, dismissed, seen_at_ms)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, ?13)
                ON CONFLICT(card_id) DO UPDATE SET title = excluded.title, body = excluded.body,
                    link = excluded.link, priority = excluded.priority, created_at_ms = excluded.created_at_ms,
                    read = excluded.read, folded = excluded.folded, dismissed = 0, seen_at_ms = excluded.seen_at_ms
                WHERE ?12 AND person_inbox_notices.owner_user_id = excluded.owner_user_id",
                params![
                    notice.card_id,
                    notice.owner_user_id,
                    notice.session_id,
                    notice.agent_id,
                    notice.title,
                    notice.body,
                    notice.link,
                    priority_text(notice.priority),
                    notice.created_at_ms as i64,
                    read,
                    notice.folded,
                    kind == REPLACE_NOTICE,
                    notice.seen_at_ms.map(|ms| ms as i64),
                ],
            )?;
            if notice.card_id.starts_with(CALL_SUMMARY_NOTICE_PREFIX) {
                let payload: serde_json::Value = serde_json::from_str(payload).map_err(decode)?;
                keep_sealed_body(
                    tx,
                    &notice.card_id,
                    payload.get(SEALED_BODY).and_then(serde_json::Value::as_str),
                )?;
            }
            if kind == REPLACE_NOTICE {
                tx.execute(
                    "DELETE FROM person_inbox_snoozes WHERE owner_user_id = ?1 AND card_id = ?2",
                    params![notice.owner_user_id, notice.card_id],
                )?;
            }
            prune(tx, &notice.owner_user_id, notice.created_at_ms)
        }
        REMOVE_NOTICE => {
            let (owner, card_id): (String, String) =
                serde_json::from_str(payload).map_err(decode)?;
            tx.execute(
                "DELETE FROM person_inbox_notices WHERE owner_user_id = ?1 AND card_id = ?2",
                params![owner, card_id],
            )?;
            tx.execute(
                "DELETE FROM person_inbox_snoozes WHERE owner_user_id = ?1 AND card_id = ?2",
                params![owner, card_id],
            )?;
            Ok(())
        }
        REMOVE_NOTICE_PREFIX => {
            let (owner, pattern): (String, String) =
                serde_json::from_str(payload).map_err(decode)?;
            tx.execute(
                "DELETE FROM person_inbox_snoozes WHERE owner_user_id = ?1 AND card_id GLOB ?2",
                params![owner, pattern],
            )?;
            tx.execute(
                "DELETE FROM person_inbox_notices WHERE owner_user_id = ?1 AND card_id GLOB ?2",
                params![owner, pattern],
            )?;
            Ok(())
        }
        WORKFLOW_STARTED => {
            let pattern: String = serde_json::from_str(payload).map_err(decode)?;
            tx.execute(
                "DELETE FROM person_inbox_snoozes WHERE card_id GLOB ?1",
                [&pattern],
            )?;
            tx.execute(
                "DELETE FROM person_inbox_notices WHERE card_id GLOB ?1",
                [&pattern],
            )?;
            Ok(())
        }
        CARD_STATE => {
            let state: CardState = serde_json::from_str(payload).map_err(decode)?;
            for card_id in &state.card_ids {
                match state.change {
                    InboxCardChange::Read { read } => tx.execute(
                        "UPDATE person_inbox_notices SET read = ?3
                        WHERE owner_user_id = ?1 AND card_id = ?2",
                        params![state.owner_user_id, card_id, read],
                    )?,
                    InboxCardChange::Seen {} => tx.execute(
                        "UPDATE person_inbox_notices
                        SET seen_at_ms = COALESCE(seen_at_ms, ?3)
                        WHERE owner_user_id = ?1 AND card_id = ?2
                          AND card_id NOT GLOB ?4 AND card_id NOT GLOB ?5 AND card_id NOT GLOB ?6
                          AND card_id NOT GLOB ?7",
                        params![
                            state.owner_user_id,
                            card_id,
                            state.at_ms as i64,
                            SMS_NOTICE_PATTERN,
                            PHONE_NOTICE_PATTERN,
                            APP_NOTICE_PATTERN,
                            PHONE_SIGN_IN_NOTICE_PATTERN,
                        ],
                    )?,
                    InboxCardChange::Snooze { until_ms: Some(until) } => tx.execute(
                        "INSERT INTO person_inbox_snoozes (owner_user_id, card_id, until_ms)
                        VALUES (?1, ?2, ?3)
                        ON CONFLICT(owner_user_id, card_id) DO UPDATE SET until_ms = excluded.until_ms",
                        params![state.owner_user_id, card_id, until as i64],
                    )?,
                    InboxCardChange::Snooze { until_ms: None } => tx.execute(
                        "DELETE FROM person_inbox_snoozes WHERE owner_user_id = ?1 AND card_id = ?2",
                        params![state.owner_user_id, card_id],
                    )?,
                    InboxCardChange::Dismiss {} | InboxCardChange::SignOut {} => {
                        tx.execute(
                            "UPDATE person_inbox_notices SET dismissed = 1, read = 1
                            WHERE owner_user_id = ?1 AND card_id = ?2",
                            params![state.owner_user_id, card_id],
                        )?;
                        tx.execute(
                            "DELETE FROM person_inbox_snoozes WHERE owner_user_id = ?1 AND card_id = ?2",
                            params![state.owner_user_id, card_id],
                        )?
                    }
                };
            }
            prune(tx, &state.owner_user_id, state.at_ms)
        }
        MUTE => {
            let mute: Mute = serde_json::from_str(payload).map_err(decode)?;
            let sql = if mute.muted {
                "INSERT OR IGNORE INTO person_inbox_mutes (owner_user_id, session_id, agent_id)
                VALUES (?1, ?2, ?3)"
            } else {
                "DELETE FROM person_inbox_mutes
                WHERE owner_user_id = ?1 AND session_id = ?2 AND agent_id = ?3"
            };
            tx.execute(
                sql,
                params![
                    mute.owner_user_id,
                    mute.origin.session_id,
                    mute.origin.agent_id
                ],
            )?;
            Ok(())
        }
        APP_RULE => {
            let write: AppRuleWrite = serde_json::from_str(payload).map_err(decode)?;
            tx.execute(
                "INSERT INTO person_inbox_app_rules (owner_user_id, app_id, rule)
                VALUES (?1, ?2, ?3)
                ON CONFLICT(owner_user_id, app_id) DO UPDATE SET rule = excluded.rule",
                params![write.owner_user_id, write.app_id, app_rule_text(write.rule)],
            )?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The notices ever written with an id from `from` up to `to`, with what the log keeps of them.
fn written_notices(
    tx: &Transaction<'_>,
    from: &str,
    to: &str,
) -> rusqlite::Result<Vec<(String, String)>> {
    tx.prepare(
        "SELECT subject_id, payload_json FROM durable_state_events
         WHERE kind = ?1 AND subject_id >= ?2 AND subject_id < ?3",
    )?
    .query_map(params![NOTICE, from, to], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .collect()
}

/// The cards an older kernel wrote for the `summary` of a call, without the call's id.
fn old_summaries(
    tx: &Transaction<'_>,
    ended_at_ms: u64,
    summary: &str,
) -> rusqlite::Result<Vec<String>> {
    let until = ended_at_ms.saturating_add(OLD_SUMMARY_WITHIN_MS);
    let old = written_notices(
        tx,
        &format!("notice_{ended_at_ms}"),
        &format!("notice_{until}"),
    )?;
    Ok(old
        .into_iter()
        .filter_map(|(card_id, payload)| {
            let notice: StoredNotice = serde_json::from_str(&payload).ok()?;
            let same = notice.title.starts_with("Call with ")
                && notice.body.as_deref()?.starts_with(summary);
            same.then_some(card_id)
        })
        .collect())
}

/// Gives the summary cards of an older kernel the id of their call, and takes their words out of the log. From then
/// on they are locked and deleted with the call like the others.
pub fn adopt_old_summary(
    tx: &Transaction<'_>,
    call_id: &str,
    ended_at_ms: u64,
    summary: &str,
) -> rusqlite::Result<()> {
    if summary.is_empty() {
        return Ok(());
    }
    for card_id in old_summaries(tx, ended_at_ms, summary)? {
        let own = format!("{CALL_SUMMARY_NOTICE_PREFIX}{call_id}:{card_id}");
        tx.execute(
            "UPDATE durable_state_events
             SET subject_id = ?3, payload_json = json_set(payload_json, '$.card_id', ?3,
                 '$.title', '', '$.body', NULL, '$.link', NULL)
             WHERE kind IN (?1, ?2) AND subject_id = ?4",
            params![NOTICE, REPLACE_NOTICE, own, card_id],
        )?;
        for table in ["person_inbox_notices", "person_inbox_snoozes"] {
            tx.execute(
                &format!("UPDATE {table} SET card_id = ?1 WHERE card_id = ?2"),
                params![own, card_id],
            )?;
        }
    }
    Ok(())
}

/// Moves what `old` was told about their own Rooms, texts, calls and Apps to the new
/// owner. Notices about this machine and its provider accounts stay with the machine.
pub fn enroll_owner_in(
    tx: &Transaction<'_>,
    enrollment: &super::owner_enrollment::OwnerEnrollment,
    threads: &[(String, String)],
) -> rusqlite::Result<()> {
    let (old, new) = (&enrollment.old, &enrollment.new);
    let notices = tx
        .prepare(
            "SELECT card_id, session_id, agent_id, link FROM person_inbox_notices
             WHERE owner_user_id = ?1",
        )?
        .query_map([old], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<Vec<(String, String, String, Option<String>)>>>()?;
    for (card, room, mut agent, mut link) in notices {
        let mut own_card = card.clone();
        if !room.is_empty() {
            if agent == WORKFLOW_RELINK_ORIGIN || !enrollment.owned_rooms.contains(&room) {
                continue;
            }
        } else if let Some(thread) = card.strip_prefix(&format!("{SMS_NOTICE_PREFIX}{old}:")) {
            let thread = threads
                .iter()
                .find(|(before, _)| before == thread)
                .map_or(thread, |(_, after)| after);
            own_card = format!("{SMS_NOTICE_PREFIX}{new}:{thread}");
            agent = format!("{SMS_NOTICE_PREFIX}{thread}");
            link = link.map(|link| {
                crate::boundary_helpers::text_link_for_thread(&link, thread).unwrap_or(link)
            });
        } else if let Some((prefix, rest)) = [PHONE_NOTICE_PREFIX, APP_NOTICE_PREFIX]
            .into_iter()
            .find_map(|prefix| Some((prefix, card.strip_prefix(&format!("{prefix}{old}:"))?)))
        {
            own_card = format!("{prefix}{new}:{rest}");
        } else if !card.starts_with(APP_NOTIFY_NOTICE_PREFIX) {
            continue;
        }
        tx.execute(
            "UPDATE OR IGNORE person_inbox_notices
             SET card_id = ?1, owner_user_id = ?2, agent_id = ?3, link = ?4
             WHERE card_id = ?5",
            params![own_card, new, agent, link, card],
        )?;
        // The person already has this very card: one is enough.
        tx.execute(
            "DELETE FROM person_inbox_notices WHERE card_id = ?1 AND owner_user_id = ?2",
            params![card, old],
        )?;
        move_snooze(tx, (old, &card), (new, &own_card))?;
    }
    for card in &enrollment.room_cards {
        move_snooze(tx, (old, card), (new, card))?;
    }
    let muted_rooms = tx
        .prepare("SELECT DISTINCT session_id FROM person_inbox_mutes WHERE owner_user_id = ?1")?
        .query_map([old], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    for room in muted_rooms {
        if enrollment.owned_rooms.contains(&room) {
            tx.execute(
                "UPDATE OR IGNORE person_inbox_mutes SET owner_user_id = ?1
                 WHERE owner_user_id = ?2 AND session_id = ?3",
                params![new, old, room],
            )?;
        }
    }
    Ok(())
}

/// The call summaries whose words are still readable in the Inbox.
pub fn readable_call_notices(tx: &Transaction<'_>) -> rusqlite::Result<Vec<(String, String)>> {
    tx.prepare(
        "SELECT card_id, body FROM person_inbox_notices WHERE card_id GLOB ?1 AND body IS NOT NULL",
    )?
    .query_map([format!("{CALL_SUMMARY_NOTICE_PREFIX}*")], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .collect()
}

pub fn keep_sealed_body(
    tx: &Transaction<'_>,
    card_id: &str,
    sealed: Option<&str>,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE person_inbox_notices
         SET sealed_body = ?2, body = CASE WHEN ?2 IS NULL THEN body END WHERE card_id = ?1",
        params![card_id, sealed],
    )
    .map(|_| ())
}

fn sealed_bodies(connection: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    connection
        .prepare(
            "SELECT card_id, sealed_body FROM person_inbox_notices WHERE sealed_body IS NOT NULL",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Forgets the notices about a deleted call: `notice_ids`, its summary, and a `summary` (when the call ended, the
/// text) that an older kernel wrote without the call's id. The event log keeps every notice as it was written, so
/// the words go there too; the event itself stays, because readers count on the sequence.
pub fn forget_call_notices(
    tx: &Transaction<'_>,
    call_id: &str,
    notice_ids: &[String],
    summary: Option<(u64, &str)>,
) -> rusqlite::Result<()> {
    let mut card_ids = notice_ids.to_vec();
    // `;` follows `:`, so this is every card id that starts with the call's own prefix.
    let own = format!("{CALL_SUMMARY_NOTICE_PREFIX}{call_id}");
    card_ids.extend(
        written_notices(tx, &format!("{own}:"), &format!("{own};"))?
            .into_iter()
            .map(|(card_id, _)| card_id),
    );
    if let Some((ended_at_ms, summary)) = summary {
        card_ids.extend(old_summaries(tx, ended_at_ms, summary)?);
    }
    for card_id in card_ids {
        tx.execute(
            "UPDATE durable_state_events
             SET payload_json = json_set(payload_json, '$.title', '', '$.body', NULL, '$.link', NULL)
             WHERE kind IN (?1, ?2) AND subject_id = ?3",
            params![NOTICE, REPLACE_NOTICE, card_id],
        )?;
        tx.execute(
            "DELETE FROM person_inbox_snoozes WHERE card_id = ?1",
            params![card_id],
        )?;
        tx.execute(
            "DELETE FROM person_inbox_notices WHERE card_id = ?1",
            params![card_id],
        )?;
    }
    Ok(())
}

fn move_snooze(
    tx: &Transaction<'_>,
    (old, card): (&str, &str),
    (new, own_card): (&str, &str),
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE OR IGNORE person_inbox_snoozes SET owner_user_id = ?1, card_id = ?2
         WHERE owner_user_id = ?3 AND card_id = ?4",
        params![new, own_card, old, card],
    )?;
    Ok(())
}

/// Drops expired and excess notices. Seen notices expire after 24 hours; unseen notices expire
/// after 7 days (row 1225). Refused workflow starts, device alerts, App notifications and
/// account sign-in notices leave by explicit resolution instead of the notice clock.
fn prune(tx: &Transaction<'_>, owner_user_id: &str, now_ms: u64) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM person_inbox_notices
         WHERE owner_user_id = ?1
           AND (created_at_ms < ?2 OR (seen_at_ms IS NOT NULL AND seen_at_ms < ?3))
           AND card_id NOT GLOB ?4 AND card_id NOT GLOB ?5
           AND card_id NOT GLOB ?6 AND card_id NOT GLOB ?7 AND card_id NOT GLOB ?8
           AND card_id NOT GLOB ?9",
        params![
            owner_user_id,
            now_ms.saturating_sub(RETENTION_MS) as i64,
            now_ms.saturating_sub(SEEN_NOTICE_RETENTION_MS) as i64,
            WORKFLOW_START_NOTICE_PATTERN,
            DEVICE_NOTICE_PATTERN,
            SMS_NOTICE_PATTERN,
            PHONE_NOTICE_PATTERN,
            APP_NOTICE_PATTERN,
            PROVIDER_ACCOUNT_NOTICE_PATTERN,
        ],
    )?;
    tx.execute(
        "DELETE FROM person_inbox_snoozes WHERE owner_user_id = ?1 AND until_ms <= ?2",
        params![owner_user_id, now_ms as i64],
    )?;
    tx.execute(
        "DELETE FROM person_inbox_notices WHERE card_id IN (
            SELECT card_id FROM person_inbox_notices WHERE owner_user_id = ?1
                AND card_id NOT GLOB ?3 AND card_id NOT GLOB ?4
                AND card_id NOT GLOB ?5 AND card_id NOT GLOB ?6 AND card_id NOT GLOB ?7
                AND card_id NOT GLOB ?8
            ORDER BY dismissed DESC, read DESC, created_at_ms ASC, card_id ASC
            LIMIT max(0, (SELECT count(*) FROM person_inbox_notices WHERE owner_user_id = ?1
                AND card_id NOT GLOB ?3 AND card_id NOT GLOB ?4
                AND card_id NOT GLOB ?5 AND card_id NOT GLOB ?6 AND card_id NOT GLOB ?7
                AND card_id NOT GLOB ?8) - ?2)
        )",
        params![
            owner_user_id,
            NOTICES_PER_OWNER,
            WORKFLOW_START_NOTICE_PATTERN,
            DEVICE_NOTICE_PATTERN,
            SMS_NOTICE_PATTERN,
            PHONE_NOTICE_PATTERN,
            APP_NOTICE_PATTERN,
            PROVIDER_ACCOUNT_NOTICE_PATTERN,
        ],
    )?;
    Ok(())
}

fn app_rule_text(rule: AppNotificationRule) -> &'static str {
    match rule {
        AppNotificationRule::BannerAndSound => "banner_and_sound",
        AppNotificationRule::CenterOnly => "center_only",
        AppNotificationRule::Off => "off",
    }
}

fn parse_app_rule(raw: &str) -> AppNotificationRule {
    match raw {
        "banner_and_sound" => AppNotificationRule::BannerAndSound,
        "off" => AppNotificationRule::Off,
        _ => AppNotificationRule::CenterOnly,
    }
}

fn priority_text(priority: PersonInboxPriority) -> &'static str {
    match priority {
        PersonInboxPriority::Normal => "normal",
        PersonInboxPriority::High => "high",
    }
}

impl DurableKernelStateStore {
    /// Kernel-owned notices may change when the account's recovery action changes.
    pub fn replace_person_notice(&self, notice: StoredNotice) -> Result<(), DaemonError> {
        self.append_event(
            REPLACE_NOTICE,
            Some(notice.card_id.clone()),
            to_payload(&notice)?,
        )?;
        Ok(())
    }

    pub fn remove_person_notice(&self, owner: &str, card_id: &str) -> Result<(), DaemonError> {
        self.append_event(
            REMOVE_NOTICE,
            Some(card_id.to_string()),
            to_payload(&(owner, card_id))?,
        )?;
        Ok(())
    }

    pub fn remove_person_notices_by_prefix(
        &self,
        owner: &str,
        prefix: &str,
    ) -> Result<bool, DaemonError> {
        let pattern = format!("{prefix}*");
        let present: bool = self
            .lock_connection("person_inbox.remove_prefix")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM person_inbox_notices WHERE owner_user_id = ?1 AND card_id GLOB ?2)",
                params![owner, pattern],
                |row| row.get(0),
            )
            .map_err(|error| error_for(error.to_string()))?;
        if present {
            self.append_event(REMOVE_NOTICE_PREFIX, None, to_payload(&(owner, &pattern))?)?;
        }
        Ok(present)
    }

    pub fn set_app_notification_rule(
        &self,
        owner_user_id: &str,
        app_id: &str,
        rule: AppNotificationRule,
    ) -> Result<(), DaemonError> {
        self.append_event(
            APP_RULE,
            Some(app_id.to_owned()),
            to_payload(&AppRuleWrite {
                owner_user_id: owner_user_id.into(),
                app_id: app_id.into(),
                rule,
            })?,
        )?;
        Ok(())
    }

    /// Stores a notice; a muted origin's notice arrives read. Past the origin's rate limit the
    /// notice folds into the origin's Noisy card, and the returned notice carries that card's id.
    pub fn record_person_notice(
        &self,
        mut notice: StoredNotice,
    ) -> Result<StoredNotice, DaemonError> {
        let origin = PersonInboxOrigin {
            session_id: notice.session_id.clone(),
            agent_id: notice.agent_id.clone(),
        };
        let state = self.person_inbox_state(&notice.owner_user_id, notice.created_at_ms)?;
        notice.read = state.mutes.contains(&origin);
        let window_start = notice.created_at_ms.saturating_sub(NOTICE_WINDOW_MS);
        let mut recent = state.notices.iter().filter(|stored| {
            !stored.is_workflow_start_refusal()
                && stored.session_id == notice.session_id
                && stored.agent_id == notice.agent_id
                && stored.created_at_ms > window_start
        });
        // A call's summary keeps its own card: it goes when the person deletes the call.
        let of_a_call = notice.card_id.starts_with(CALL_SUMMARY_NOTICE_PREFIX);
        if !of_a_call
            && recent.clone().filter(|stored| stored.folded == 0).count() >= NOTICE_RATE_LIMIT
        {
            if let Some(noisy) = recent.find(|stored| stored.folded > 0) {
                notice.card_id = noisy.card_id.clone();
            }
            notice.folded = 1;
        }
        let mut payload = to_payload(&notice)?;
        if let (true, Some(key), Some(body)) = (
            of_a_call,
            self.text_lock.public_key(),
            notice.body.as_deref(),
        ) {
            payload["body"] = serde_json::Value::Null;
            payload[SEALED_BODY] = text_lock::seal_notice(&key, &notice.card_id, body)?.into();
        }
        self.append_event(NOTICE, Some(notice.card_id.clone()), payload)?;
        Ok(notice)
    }

    pub fn record_workflow_start_refusal(&self, notice: StoredNotice) -> Result<(), DaemonError> {
        self.append_event(
            WORKFLOW_START_REFUSED,
            Some(notice.card_id.clone()),
            to_payload(&notice)?,
        )?;
        Ok(())
    }

    pub fn clear_workflow_start_refusals(&self, prefix: &str) -> Result<bool, DaemonError> {
        let pattern = format!("{prefix}*");
        let present: bool = self
            .lock_connection("person_inbox.workflow_start")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM person_inbox_notices WHERE card_id GLOB ?1)",
                [&pattern],
                |row| row.get(0),
            )
            .map_err(|error| error_for(error.to_string()))?;
        if present {
            self.append_event(WORKFLOW_STARTED, None, to_payload(&pattern)?)?;
        }
        Ok(present)
    }

    pub fn set_person_inbox_card_state(
        &self,
        owner_user_id: &str,
        card_ids: Vec<String>,
        change: InboxCardChange,
        at_ms: u64,
    ) -> Result<(), DaemonError> {
        let state = CardState {
            owner_user_id: owner_user_id.into(),
            card_ids,
            change,
            at_ms,
        };
        self.append_event(CARD_STATE, None, to_payload(&state)?)?;
        Ok(())
    }

    pub fn set_person_inbox_mute(
        &self,
        owner_user_id: &str,
        origin: PersonInboxOrigin,
        muted: bool,
    ) -> Result<(), DaemonError> {
        let mute = Mute {
            owner_user_id: owner_user_id.into(),
            origin,
            muted,
        };
        self.append_event(MUTE, None, to_payload(&mute)?)?;
        Ok(())
    }

    /// Notices within retention (excluding dismissed), newest first, and the snoozes that have not ended.
    pub fn person_inbox_state(
        &self,
        owner_user_id: &str,
        now_ms: u64,
    ) -> Result<PersonInboxState, DaemonError> {
        let connection = self.lock_connection("person_inbox.read")?;
        let read = || -> rusqlite::Result<(PersonInboxState, BTreeMap<String, String>)> {
            let notices = read_notices(&connection, owner_user_id, now_ms, false)?;
            let mut snoozes = connection.prepare(
                "SELECT card_id, until_ms FROM person_inbox_snoozes
                WHERE owner_user_id = ?1 AND until_ms > ?2",
            )?;
            let snoozes = snoozes
                .query_map(params![owner_user_id, now_ms as i64], |row| {
                    Ok((row.get(0)?, row.get::<_, i64>(1)? as u64))
                })?
                .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
            let mut mutes = connection.prepare(
                "SELECT session_id, agent_id FROM person_inbox_mutes WHERE owner_user_id = ?1
                ORDER BY session_id, agent_id",
            )?;
            let mutes = mutes
                .query_map(params![owner_user_id], |row| {
                    Ok(PersonInboxOrigin {
                        session_id: row.get(0)?,
                        agent_id: row.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut app_rules_stmt = connection.prepare(
                "SELECT app_id, rule FROM person_inbox_app_rules WHERE owner_user_id = ?1",
            )?;
            let app_rules = app_rules_stmt
                .query_map(params![owner_user_id], |row| {
                    let app_id: String = row.get(0)?;
                    let rule: String = row.get(1)?;
                    Ok((app_id, parse_app_rule(&rule)))
                })?
                .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
            let state = PersonInboxState {
                notices,
                snoozes,
                mutes,
                app_rules,
            };
            Ok((state, sealed_bodies(&connection)?))
        };
        let read = read().map_err(|error| error_for(error.to_string()));
        // The Vault is asked after the database is free again.
        drop(connection);
        let (mut state, sealed) = read?;
        text_lock::open_notices(&self.text_lock, &sealed, &mut state.notices);
        Ok(state)
    }

    /// All notices within retention, including dismissed rows, so reconcilers do not resurrect
    /// a notice the owner already dismissed for the same unchanged condition.
    pub fn person_inbox_all_notices(
        &self,
        owner_user_id: &str,
        now_ms: u64,
    ) -> Result<Vec<StoredNotice>, DaemonError> {
        let connection = self.lock_connection("person_inbox.read_all")?;
        let read = read_notices(&connection, owner_user_id, now_ms, true)
            .and_then(|notices| Ok((notices, sealed_bodies(&connection)?)))
            .map_err(|error| error_for(error.to_string()));
        drop(connection);
        let (mut notices, sealed) = read?;
        text_lock::open_notices(&self.text_lock, &sealed, &mut notices);
        Ok(notices)
    }

    /// Returns open (non-dismissed, within retention) notice `(card_id, created_at_ms)` pairs for
    /// one agent whose `card_id` starts with `prefix`, without loading snoozes, mutes, app rules,
    /// or sealed bodies.
    pub fn open_person_notice_ids_for_agent(
        &self,
        owner_user_id: &str,
        session_id: &str,
        agent_id: &str,
        prefix: &str,
        now_ms: u64,
    ) -> Result<Vec<(String, u64)>, DaemonError> {
        let pattern = format!("{prefix}*");
        let connection = self.lock_connection("person_inbox.open_ids_for_agent")?;
        let mut stmt = connection
            .prepare(
                "SELECT card_id, created_at_ms
                 FROM person_inbox_notices
                 WHERE owner_user_id = ?1
                   AND session_id = ?2
                   AND agent_id = ?3
                   AND dismissed = 0
                   AND card_id GLOB ?4
                   AND created_at_ms >= ?5
                   AND (seen_at_ms IS NULL OR seen_at_ms >= ?6)
                 ORDER BY created_at_ms ASC, card_id ASC",
            )
            .map_err(|error| error_for(error.to_string()))?;
        let ids = stmt
            .query_map(
                params![
                    owner_user_id,
                    session_id,
                    agent_id,
                    pattern,
                    now_ms.saturating_sub(RETENTION_MS) as i64,
                    now_ms.saturating_sub(SEEN_NOTICE_RETENTION_MS) as i64,
                ],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64)),
            )
            .map_err(|error| error_for(error.to_string()))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|error| error_for(error.to_string()))?;
        Ok(ids)
    }
}

fn read_notices(
    connection: &Connection,
    owner_user_id: &str,
    now_ms: u64,
    include_dismissed: bool,
) -> rusqlite::Result<Vec<StoredNotice>> {
    let sql = if include_dismissed {
        "SELECT card_id, session_id, agent_id, title, body, link, priority, created_at_ms, read,
            folded, seen_at_ms
        FROM person_inbox_notices
        WHERE owner_user_id = ?1
          AND (
              (created_at_ms >= ?2 AND (seen_at_ms IS NULL OR seen_at_ms >= ?3))
              OR card_id GLOB ?4 OR card_id GLOB ?5
              OR card_id GLOB ?6 OR card_id GLOB ?7 OR card_id GLOB ?8
              OR card_id GLOB ?9
          )
        ORDER BY created_at_ms DESC, card_id ASC"
    } else {
        "SELECT card_id, session_id, agent_id, title, body, link, priority, created_at_ms, read,
            folded, seen_at_ms
        FROM person_inbox_notices
        WHERE owner_user_id = ?1 AND dismissed = 0
          AND (
              (created_at_ms >= ?2 AND (seen_at_ms IS NULL OR seen_at_ms >= ?3))
              OR card_id GLOB ?4 OR card_id GLOB ?5
              OR card_id GLOB ?6 OR card_id GLOB ?7 OR card_id GLOB ?8
              OR card_id GLOB ?9
          )
        ORDER BY created_at_ms DESC, card_id ASC"
    };
    let mut stmt = connection.prepare(sql)?;
    let mut notices = stmt
        .query_map(
            params![
                owner_user_id,
                now_ms.saturating_sub(RETENTION_MS) as i64,
                now_ms.saturating_sub(SEEN_NOTICE_RETENTION_MS) as i64,
                WORKFLOW_START_NOTICE_PATTERN,
                DEVICE_NOTICE_PATTERN,
                SMS_NOTICE_PATTERN,
                PHONE_NOTICE_PATTERN,
                APP_NOTICE_PATTERN,
                PROVIDER_ACCOUNT_NOTICE_PATTERN,
            ],
            |row| {
                Ok(StoredNotice {
                    card_id: row.get(0)?,
                    owner_user_id: owner_user_id.into(),
                    session_id: row.get(1)?,
                    agent_id: row.get(2)?,
                    title: row.get(3)?,
                    body: row.get(4)?,
                    link: row.get(5)?,
                    priority: if row.get::<_, String>(6)? == "high" {
                        PersonInboxPriority::High
                    } else {
                        PersonInboxPriority::Normal
                    },
                    created_at_ms: row.get::<_, i64>(7)? as u64,
                    read: row.get(8)?,
                    folded: row.get(9)?,
                    seen_at_ms: row.get::<_, Option<i64>>(10)?.map(|ms| ms as u64),
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for notice in &mut notices {
        // A text's words stay with the text, so its deletion takes them out of the notice too.
        if let Some(thread_id) = notice.agent_id.strip_prefix(SMS_NOTICE_PREFIX) {
            if notice.card_id.starts_with(SMS_NOTICE_PREFIX) {
                let text_id = notice
                    .link
                    .as_deref()
                    .and_then(|link| link.split_once(SMS_NOTICE_TEXT_ID))
                    .map(|(_, id)| id);
                notice.body = super::messages::forget::notice_preview(
                    connection,
                    owner_user_id,
                    thread_id,
                    text_id,
                )?;
            }
        }
    }
    Ok(notices)
}

/// Clears the text previews older versions stored with a notice and in its events.
pub fn clear_text_previews(tx: &Transaction<'_>) -> rusqlite::Result<usize> {
    let mut cleared = tx.execute(
        "UPDATE durable_state_events
         SET payload_json = json_set(payload_json, '$.body', NULL)
         WHERE kind IN (?1, ?2) AND json_valid(payload_json)
           AND json_extract(payload_json, '$.card_id') GLOB ?3
           AND json_extract(payload_json, '$.body') IS NOT NULL",
        params![NOTICE, REPLACE_NOTICE, SMS_NOTICE_PATTERN],
    )?;
    let stored: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master
         WHERE type = 'table' AND name = 'person_inbox_notices')",
        [],
        |row| row.get(0),
    )?;
    if stored {
        cleared += tx.execute(
            "UPDATE person_inbox_notices SET body = NULL
             WHERE card_id GLOB ?1 AND body IS NOT NULL",
            [SMS_NOTICE_PATTERN],
        )?;
    }
    Ok(cleared)
}

fn to_payload(value: &impl Serialize) -> Result<serde_json::Value, DaemonError> {
    serde_json::to_value(value).map_err(|error| error_for(error.to_string()))
}

fn error_for(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "person_inbox",
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(card_id: &str, created_at_ms: u64) -> StoredNotice {
        StoredNotice {
            card_id: card_id.into(),
            owner_user_id: "owner".into(),
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
            title: format!("Done {card_id}"),
            body: None,
            link: None,
            priority: PersonInboxPriority::Normal,
            created_at_ms,
            read: false,
            seen_at_ms: None,
            folded: 0,
        }
    }

    #[test]
    fn workflow_refusals_fold_by_caller_and_clear_only_the_accepted_endpoint() {
        let dir = crate::test_support::TestWorktree::new("workflow-start-notice");
        let path = dir.path().join("state.sqlite3");
        let key = "workflow-start:one:";
        let caller = "workflow-start:one:local";
        let other_caller = "workflow-start:one:other";
        let other_endpoint = "workflow-start:two:local";
        let now = 2 * RETENTION_MS;
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            for card in [caller, other_caller, other_endpoint, caller] {
                store
                    .record_workflow_start_refusal(notice(card, now))
                    .unwrap();
            }
            store
                .set_person_inbox_card_state(
                    "owner",
                    vec![caller.into(), other_endpoint.into()],
                    InboxCardChange::Snooze {
                        until_ms: Some(now + 3 * RETENTION_MS),
                    },
                    now,
                )
                .unwrap();
        }
        let store = DurableKernelStateStore::open(path).unwrap();
        let state = store
            .person_inbox_state("owner", now + 2 * RETENTION_MS)
            .unwrap();
        assert_eq!(state.notices.len(), 3);
        assert_eq!(
            state
                .notices
                .iter()
                .find(|n| n.card_id == caller)
                .unwrap()
                .folded,
            1
        );
        assert!(store.clear_workflow_start_refusals(key).unwrap());
        assert!(!store.clear_workflow_start_refusals(key).unwrap());
        let state = store.person_inbox_state("owner", now).unwrap();
        assert_eq!(state.notices[0].card_id, other_endpoint);
        assert_eq!(state.notices.len(), 1);
        assert!(!state.snoozes.contains_key(caller));
        assert!(state.snoozes.contains_key(other_endpoint));
    }

    #[test]
    fn the_inbox_state_survives_a_restart_and_a_muted_origin_s_notice_arrives_read() {
        let dir = crate::test_support::TestWorktree::new("person-inbox-state");
        let path = dir.path().join("state.sqlite3");
        let now = 10 * RETENTION_MS;
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            store.record_person_notice(notice("n1", now)).unwrap();
            store
                .set_person_inbox_card_state(
                    "owner",
                    vec!["n1".into()],
                    InboxCardChange::Read { read: true },
                    now,
                )
                .unwrap();
            store
                .set_person_inbox_card_state(
                    "owner",
                    vec!["interaction-1".into()],
                    InboxCardChange::Snooze {
                        until_ms: Some(now + 3_600_000),
                    },
                    now,
                )
                .unwrap();
            let origin = PersonInboxOrigin {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            };
            store.set_person_inbox_mute("owner", origin, true).unwrap();
            assert!(
                store
                    .record_person_notice(notice("n2", now + 1))
                    .unwrap()
                    .read
            );
        }
        let store = DurableKernelStateStore::open(path.clone()).unwrap();
        let state = store.person_inbox_state("owner", now + 2).unwrap();
        assert_eq!(
            state
                .notices
                .iter()
                .map(|n| (n.card_id.as_str(), n.read))
                .collect::<Vec<_>>(),
            [("n2", true), ("n1", true)]
        );
        assert_eq!(state.snoozes.get("interaction-1"), Some(&(now + 3_600_000)));
        assert_eq!(state.mutes.len(), 1);
        assert!(
            store
                .person_inbox_state("owner", now + 3_600_000)
                .unwrap()
                .snoozes
                .is_empty(),
            "a snooze ends on time"
        );
        assert!(
            store.person_inbox_state("someone-else", now).unwrap() == PersonInboxState::default()
        );
    }

    #[test]
    fn notices_leave_after_seven_days_and_past_the_limit_the_oldest_read_goes_first() {
        let dir = crate::test_support::TestWorktree::new("person-inbox-limit");
        let store = DurableKernelStateStore::open(dir.path().join("state.sqlite3")).unwrap();
        let start = 10 * RETENTION_MS;
        store.record_person_notice(notice("old", start)).unwrap();
        // An active, read condition is neither an eviction candidate nor part of the limit.
        let mut battery = notice("device:battery_low", start + RETENTION_MS);
        battery.session_id.clear();
        battery.agent_id = battery.card_id.clone();
        battery.read = true;
        store.replace_person_notice(battery).unwrap();
        store
            .record_person_notice(notice("unread", start + RETENTION_MS))
            .unwrap();
        store
            .record_person_notice(notice("read", start + RETENTION_MS + 1))
            .unwrap();
        store
            .set_person_inbox_card_state(
                "owner",
                vec!["read".into()],
                InboxCardChange::Read { read: true },
                start + RETENTION_MS + 1,
            )
            .unwrap();
        for index in 0..NOTICES_PER_OWNER - 1 {
            // One agent each, so the rate limit leaves every notice its own card.
            let mut sent = notice(
                &format!("n{index:04}"),
                start + RETENTION_MS + 2 + index as u64,
            );
            sent.agent_id = format!("agent-{index}");
            store.record_person_notice(sent).unwrap();
        }
        let state = store
            .person_inbox_state("owner", start + RETENTION_MS + 2_000)
            .unwrap();
        let ids = state
            .notices
            .iter()
            .map(|n| n.card_id.as_str())
            .collect::<Vec<_>>();
        assert!(ids.contains(&"device:battery_low"));
        assert_eq!(ids.len(), NOTICES_PER_OWNER as usize + 1);
        assert!(!ids.contains(&"old"), "past retention");
        assert!(!ids.contains(&"read"), "the oldest read notice goes first");
        assert!(ids.contains(&"unread"));
    }

    #[test]
    fn opening_store_purges_legacy_copied_account_and_unregistered_kernel_notices() {
        let dir = crate::test_support::TestWorktree::new("person-inbox-purge");
        let path = dir.path().join("state.sqlite3");
        let now = 10 * RETENTION_MS;
        {
            let _store = DurableKernelStateStore::open(path.clone()).unwrap();
        }
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            // Simulate legacy rows already present on a live kernel before upgrade.
            conn.execute(
                "INSERT INTO person_inbox_notices (card_id, owner_user_id, session_id, agent_id,
                    title, body, link, priority, created_at_ms, read, folded)
                 VALUES
                    ('provider-account:owner:codex:copied1', 'owner', '', 'provider-account:copied1',
                     'Copied account copied1 was copied to ns3042610', 'Sign in there once', NULL, 'normal', ?1, 0, 0),
                    ('provider-account:owner:codex:expired1', 'owner', '', 'provider-account:expired1',
                     'Sign in again on ns3042610', 'Session expired', NULL, 'high', ?1, 0, 0),
                    ('notice_kernel_watchdog', 'owner', 'kernel', 'kernel',
                     'This kernel restarted itself', 'Detail', NULL, 'high', ?1, 0, 0),
                    ('notice_agent_requested', 'owner', 'room-1', 'agent-1',
                     'Build finished', NULL, NULL, 'normal', ?1, 0, 0)",
                params![now as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO person_inbox_snoozes (owner_user_id, card_id, until_ms)
                 VALUES
                    ('owner', 'provider-account:owner:codex:copied1', ?1),
                    ('owner', 'notice_kernel_watchdog', ?1),
                    ('owner', 'notice_agent_requested', ?1)",
                params![(now + 60_000) as i64],
            )
            .unwrap();
        }
        let store = DurableKernelStateStore::open(path).unwrap();
        let state = store.person_inbox_state("owner", now).unwrap();
        let ids: Vec<&str> = state.notices.iter().map(|n| n.card_id.as_str()).collect();
        assert!(
            !ids.contains(&"provider-account:owner:codex:copied1"),
            "normal-priority copied account sign-in advisory must be purged on open"
        );
        assert!(
            !ids.contains(&"notice_kernel_watchdog"),
            "unregistered kernel watchdog notice must be purged on open"
        );
        assert!(
            ids.contains(&"provider-account:owner:codex:expired1"),
            "high-priority sign-in recovery notice must be preserved"
        );
        assert!(
            ids.contains(&"notice_agent_requested"),
            "agent-requested notice must be preserved"
        );
        assert!(!state
            .snoozes
            .contains_key("provider-account:owner:codex:copied1"));
        assert!(!state.snoozes.contains_key("notice_kernel_watchdog"));
        assert!(state.snoozes.contains_key("notice_agent_requested"));
    }

    #[test]
    fn dismissed_notices_leave_inbox_state_survive_restart_and_migrate_legacy_tables() {
        let dir = crate::test_support::TestWorktree::new("person-inbox-dismiss");
        let path = dir.path().join("state.sqlite3");
        let now = 10 * RETENTION_MS;
        {
            // Legacy table without the dismissed column migrates cleanly on open.
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE person_inbox_notices (
                    card_id TEXT PRIMARY KEY, owner_user_id TEXT NOT NULL, session_id TEXT NOT NULL,
                    agent_id TEXT NOT NULL, title TEXT NOT NULL, body TEXT, link TEXT,
                    priority TEXT NOT NULL, created_at_ms INTEGER NOT NULL, read INTEGER NOT NULL,
                    folded INTEGER NOT NULL
                );",
            )
            .unwrap();
        }
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            store.record_person_notice(notice("n1", now)).unwrap();
            store.record_person_notice(notice("n2", now + 1)).unwrap();
            store
                .set_person_inbox_card_state(
                    "owner",
                    vec!["n1".into()],
                    InboxCardChange::Snooze {
                        until_ms: Some(now + 60_000),
                    },
                    now + 2,
                )
                .unwrap();
            store
                .set_person_inbox_card_state(
                    "owner",
                    vec!["n1".into()],
                    InboxCardChange::Dismiss {},
                    now + 3,
                )
                .unwrap();
        }
        let store = DurableKernelStateStore::open(path).unwrap();
        let state = store.person_inbox_state("owner", now + 4).unwrap();
        assert_eq!(
            state
                .notices
                .iter()
                .map(|n| n.card_id.as_str())
                .collect::<Vec<_>>(),
            ["n2"],
            "dismissed notice stays out of inbox state across restart"
        );
        assert!(
            !state.snoozes.contains_key("n1"),
            "dismissing a snoozed notice clears its snooze"
        );
        let all = store.person_inbox_all_notices("owner", now + 4).unwrap();
        assert_eq!(
            all.iter().map(|n| n.card_id.as_str()).collect::<Vec<_>>(),
            ["n2", "n1"],
            "reconcilers still see dismissed rows so unchanged conditions are not resurrected"
        );
    }

    #[test]
    fn seen_notices_expire_after_24h_unseen_after_7d_and_app_rules_persist() {
        let dir = crate::test_support::TestWorktree::new("person-inbox-seen-and-rules");
        let path = dir.path().join("state.sqlite3");
        let base = 10 * RETENTION_MS;
        let seen_at = base + 5_000;
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            store.record_person_notice(notice("seen-1", base)).unwrap();
            store
                .record_person_notice(notice("unseen-1", base))
                .unwrap();
            store
                .replace_person_notice(StoredNotice {
                    card_id: format!("{PHONE_NOTICE_PREFIX}owner:call-1"),
                    owner_user_id: "owner".into(),
                    session_id: String::new(),
                    agent_id: format!("{PHONE_NOTICE_PREFIX}call-1"),
                    title: "Missed call".into(),
                    body: None,
                    link: None,
                    priority: PersonInboxPriority::High,
                    created_at_ms: base,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                })
                .unwrap();
            // Opening Notification Center marks visible notices seen (idempotent once set; App notices stay untouched).
            store
                .set_person_inbox_card_state(
                    "owner",
                    vec![
                        "seen-1".into(),
                        format!("{PHONE_NOTICE_PREFIX}owner:call-1"),
                    ],
                    InboxCardChange::Seen {},
                    seen_at,
                )
                .unwrap();
            // A second Seen call later must not reset seen_at_ms or extend the 24h window.
            store
                .set_person_inbox_card_state(
                    "owner",
                    vec!["seen-1".into()],
                    InboxCardChange::Seen {},
                    seen_at + 10 * 60 * 60 * 1_000,
                )
                .unwrap();
            store
                .set_app_notification_rule(
                    "owner",
                    crate::local::BUILTIN_MAIL_APP_ID,
                    AppNotificationRule::BannerAndSound,
                )
                .unwrap();
            store
                .set_app_notification_rule(
                    "owner",
                    crate::local::BUILTIN_PHONE_APP_ID,
                    AppNotificationRule::Off,
                )
                .unwrap();
        }
        let store = DurableKernelStateStore::open(path).unwrap();
        // Before 24h after seen_at: seen-1 still present with original seen_at_ms; App card unaffected.
        let before_24h = store
            .person_inbox_state("owner", seen_at + SEEN_NOTICE_RETENTION_MS - 1)
            .unwrap();
        let seen_row = before_24h
            .notices
            .iter()
            .find(|n| n.card_id == "seen-1")
            .expect("seen notice stays within 24h");
        assert_eq!(seen_row.seen_at_ms, Some(seen_at));
        let phone_row = before_24h
            .notices
            .iter()
            .find(|n| n.card_id == format!("{PHONE_NOTICE_PREFIX}owner:call-1"))
            .expect("app notice stays until handled");
        assert_eq!(phone_row.seen_at_ms, None);
        assert_eq!(
            before_24h.app_rules.get(crate::local::BUILTIN_MAIL_APP_ID),
            Some(&AppNotificationRule::BannerAndSound)
        );
        assert_eq!(
            before_24h.app_rules.get(crate::local::BUILTIN_PHONE_APP_ID),
            Some(&AppNotificationRule::Off)
        );

        // Just past 24h after seen_at: seen-1 is pruned, unseen-1 and phone card remain.
        let after_24h = store
            .person_inbox_state("owner", seen_at + SEEN_NOTICE_RETENTION_MS + 1)
            .unwrap();
        assert!(
            !after_24h.notices.iter().any(|n| n.card_id == "seen-1"),
            "seen notice leaves after 24h"
        );
        assert!(
            after_24h.notices.iter().any(|n| n.card_id == "unseen-1"),
            "unseen notice stays past 24h"
        );
        assert!(after_24h
            .notices
            .iter()
            .any(|n| n.card_id == format!("{PHONE_NOTICE_PREFIX}owner:call-1")));

        // Past 7 days: unseen-1 leaves, phone card remains until handled in Phone.
        let after_7d = store
            .person_inbox_state("owner", base + RETENTION_MS + 1)
            .unwrap();
        assert!(
            !after_7d.notices.iter().any(|n| n.card_id == "unseen-1"),
            "unseen notice leaves after 7d"
        );
        assert!(
            after_7d
                .notices
                .iter()
                .any(|n| n.card_id == format!("{PHONE_NOTICE_PREFIX}owner:call-1")),
            "app notification stays until handled"
        );
        assert!(store
            .remove_person_notices_by_prefix("owner", PHONE_NOTICE_PREFIX)
            .unwrap());
        assert!(store
            .person_inbox_state("owner", base + RETENTION_MS + 2)
            .unwrap()
            .notices
            .is_empty());
    }

    #[test]
    fn a_dismissed_account_sign_in_notice_is_remembered_until_it_is_removed() {
        let dir = crate::test_support::TestWorktree::new("person-inbox-account-notice");
        let store = DurableKernelStateStore::open(dir.path().join("state.sqlite3")).unwrap();
        let base = 10 * RETENTION_MS;
        let id = "provider-account:owner:claude:work";
        let mut account = notice(id, base);
        account.priority = PersonInboxPriority::High;
        store.replace_person_notice(account).unwrap();
        for change in [InboxCardChange::Seen {}, InboxCardChange::Dismiss {}] {
            store
                .set_person_inbox_card_state("owner", vec![id.into()], change, base + 1)
                .unwrap();
        }
        // A later notice prunes what is past retention.
        let later = base + 4 * RETENTION_MS;
        store.record_person_notice(notice("later", later)).unwrap();
        let known = |at| {
            store
                .person_inbox_all_notices("owner", at)
                .unwrap()
                .iter()
                .any(|notice| notice.card_id == id)
        };
        assert!(known(later), "the dismissal holds past both retentions");
        assert!(
            !store
                .person_inbox_state("owner", later)
                .unwrap()
                .notices
                .iter()
                .any(|notice| notice.card_id == id),
            "it stays dismissed"
        );
        store.remove_person_notice("owner", id).unwrap();
        assert!(
            !known(later),
            "the account needs nothing more: nothing is kept"
        );
    }
}
