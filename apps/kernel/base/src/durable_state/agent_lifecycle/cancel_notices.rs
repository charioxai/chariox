// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Passive cancellation notices: bounded rendering and once-only delivery settlement.
use super::*;

/// Keep at most this many newest cancellation notices in full; older ones fold into one count line.
pub const MAX_FULL_CANCELLATION_NOTICES: usize = 3;
/// Strict byte cap for the entire `<chariox-owner-cancellations>...</chariox-owner-cancellations>` block.
pub const MAX_CANCELLATION_CONTEXT_BYTES: usize = 2_048;

const MAX_WORK_ID_BYTES: usize = 128;
const MAX_REASON_BYTES: usize = 96;
const MAX_MESSAGE_BYTES: usize = 512;
const HEADER: &str = "The work and waits below were cancelled. Keep that work cancelled; do not restart it or send a courtesy reply (these notices settle automatically when this turn ends).";

/// Bounded view of unsettled `work_cancelled` notices for one agent's next turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancellationNoticeSummary {
    /// Total count of unsettled `work_cancelled` notices for `(room, agent)`.
    pub total: usize,
    /// Highest inbox sequence across all unsettled `work_cancelled` notices.
    pub max_sequence: u64,
    /// Up to `limit` newest unsettled `work_cancelled` notices, in ascending sequence order.
    pub newest: Vec<InboxEvent>,
}

pub fn initialize(db: &Connection) -> Result<(), DaemonError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_cancel_notice_turns(\
             room_id TEXT NOT NULL,\
             agent_id TEXT NOT NULL,\
             prompt_id TEXT NOT NULL,\
             through_sequence INTEGER NOT NULL,\
             delivered INTEGER NOT NULL DEFAULT 0,\
             ended INTEGER NOT NULL DEFAULT 0,\
             PRIMARY KEY(room_id,agent_id,prompt_id)\
         ) WITHOUT ROWID;",
    )
    .map_err(sql)?;
    let has_ended: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_cancel_notice_turns') WHERE name='ended')",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if !has_ended {
        db.execute_batch(
            "ALTER TABLE agent_cancel_notice_turns ADD COLUMN ended INTEGER NOT NULL DEFAULT 0;",
        )
        .map_err(sql)?;
    }
    Ok(())
}

impl DurableKernelStateStore {
    /// Returns the total count, highest sequence, and newest `limit` unsettled `work_cancelled`
    /// notices for `(room, agent)` in ascending sequence order.
    pub fn agent_cancellation_notice_summary(
        &self,
        room: &str,
        agent: &str,
        limit: usize,
    ) -> Result<CancellationNoticeSummary, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.cancellation_notice_summary")?;
        let (total_raw, max_raw): (i64, i64) = db
            .query_row(
                &format!(
                    "SELECT COUNT(*), COALESCE(MAX(sequence), 0) FROM agent_inbox \
                     WHERE room_id=?1 AND agent_id=?2 AND {UNSETTLED_INBOX_PREDICATE} \
                     AND json_valid(payload) AND json_extract(payload,'$.kind')='work_cancelled' \
                     AND json_extract(payload,'$.state') IN ('pending','acknowledged')"
                ),
                params![room, agent],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(sql)?;
        let total =
            usize::try_from(total_raw).map_err(|_| error("corrupt cancellation notice count"))?;
        let max_sequence =
            u64::try_from(max_raw).map_err(|_| error("corrupt cancellation notice sequence"))?;
        if total == 0 || limit == 0 {
            return Ok(CancellationNoticeSummary {
                total,
                max_sequence,
                newest: Vec::new(),
            });
        }
        let limit_sql = i64::try_from(limit)
            .map_err(|_| error("cancellation notice limit exceeds durable storage bound"))?;
        let mut q = db
            .prepare(&format!(
                "SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox \
                 WHERE room_id=?1 AND agent_id=?2 AND {UNSETTLED_INBOX_PREDICATE} \
                 AND json_valid(payload) AND json_extract(payload,'$.kind')='work_cancelled' \
                 AND json_extract(payload,'$.state') IN ('pending','acknowledged') \
                 ORDER BY sequence DESC LIMIT ?3"
            ))
            .map_err(sql)?;
        let rows = q
            .query_map(params![room, agent, limit_sql], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        let mut newest = Vec::with_capacity(total.min(limit));
        for row in rows {
            let (sequence, source, occurrence, payload) = row.map_err(sql)?;
            newest.push(decode_inbox(
                sequence,
                room,
                agent,
                &source,
                &occurrence,
                &payload,
            )?);
        }
        newest.reverse();
        Ok(CancellationNoticeSummary {
            total,
            max_sequence,
            newest,
        })
    }

    /// Fast read check so ordinary turns without cancellation notices skip writer-thread hops
    /// when delivery is confirmed.
    pub fn has_undelivered_cancellation_notice_turn(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.cancel_notice_turn")?;
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_cancel_notice_turns \
             WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3 AND delivered=0)",
            params![room, agent, prompt],
            |r| r.get(0),
        )
        .map_err(sql)
    }

    /// True whenever `prompt` has a recorded cancellation-notice tracking row, whether or not
    /// delivery was already marked. Used before clearing omitted notices so late context fitting
    /// (such as Claude native receipt hooks) still preserves pending notices.
    pub fn has_cancellation_notice_turn(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.cancel_notice_turn_any")?;
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_cancel_notice_turns \
             WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3)",
            params![room, agent, prompt],
            |r| r.get(0),
        )
        .map_err(sql)
    }

    /// True once `prompt` both carried specific `<chariox-owner-cancellations>` details through
    /// provider fitting and completed delivery.
    pub fn has_delivered_cancellation_notice_turn(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.cancel_notice_turn_delivered")?;
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_cancel_notice_turns \
             WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3 AND delivered=1)",
            params![room, agent, prompt],
            |r| r.get(0),
        )
        .map_err(sql)
    }
}

pub fn apply(tx: &Transaction<'_>, op: Operation) -> Result<Outcome, DaemonError> {
    match op {
        Operation::RecordCancellationNoticeTurn {
            room,
            agent,
            prompt,
            through_sequence,
        } => {
            tx.execute(
                "INSERT INTO agent_cancel_notice_turns(room_id,agent_id,prompt_id,through_sequence,delivered,ended) \
                 VALUES(?1,?2,?3,?4,0,0) \
                 ON CONFLICT(room_id,agent_id,prompt_id) DO UPDATE SET \
                     delivered=CASE WHEN excluded.through_sequence>agent_cancel_notice_turns.through_sequence \
                         THEN 0 ELSE agent_cancel_notice_turns.delivered END,\
                     ended=CASE WHEN excluded.through_sequence>agent_cancel_notice_turns.through_sequence \
                         THEN 0 ELSE agent_cancel_notice_turns.ended END,\
                     through_sequence=MAX(agent_cancel_notice_turns.through_sequence,excluded.through_sequence)",
                params![room, agent, prompt, sql_integer(through_sequence)?],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        Operation::MarkCancellationNoticeTurnDelivered {
            room,
            agent,
            prompt,
        } => {
            let record: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT through_sequence,ended FROM agent_cancel_notice_turns \
                     WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3",
                    params![room, agent, prompt],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(sql)?;
            if let Some((through_sequence, ended)) = record {
                if ended != 0 {
                    // The fast turn already ended cleanly before its delivery confirmation
                    // reached durable state; settle the carried notices now.
                    settle_through(tx, &room, &agent, &prompt, through_sequence)?;
                } else {
                    tx.execute(
                        "UPDATE agent_cancel_notice_turns SET delivered=1 \
                         WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3",
                        params![room, agent, prompt],
                    )
                    .map_err(sql)?;
                }
            }
            Ok(Outcome::Saved)
        }
        Operation::ClearCancellationNoticeTurn {
            room,
            agent,
            prompt,
        } => {
            tx.execute(
                "DELETE FROM agent_cancel_notice_turns \
                 WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3",
                params![room, agent, prompt],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        _ => Err(error("invalid cancellation notice operation")),
    }
}

fn settle_through(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    prompt: &str,
    through_sequence: i64,
) -> Result<usize, DaemonError> {
    tx.execute(
        "DELETE FROM agent_cancel_notice_turns \
         WHERE room_id=?1 AND agent_id=?2 \
         AND (prompt_id=?3 OR (ended=1 AND through_sequence<=?4))",
        params![room, agent, prompt, through_sequence],
    )
    .map_err(sql)?;
    tx.execute(
        &format!(
            "UPDATE agent_inbox SET payload=json_set(payload,'$.state','handled') \
             WHERE room_id=?1 AND agent_id=?2 AND sequence<=?3 \
             AND {UNSETTLED_INBOX_PREDICATE} AND json_valid(payload) \
             AND json_extract(payload,'$.kind')='work_cancelled' \
             AND json_extract(payload,'$.state') IN ('pending','acknowledged')"
        ),
        params![room, agent, through_sequence],
    )
    .map_err(sql)
}

/// Called inside a turn-ending transaction. Settles the `work_cancelled` notices carried by `prompt`
/// (up to its recorded `through_sequence`) if and only if `settle_if_delivered` is true and
/// delivery to the provider was confirmed (`delivered = 1`). When `settle_if_delivered` is true
/// and delivery confirmation has not yet arrived (`delivered = 0`), the tracking row is retained
/// with `ended = 1` so the subsequent `MarkCancellationNoticeTurnDelivered` still settles it.
pub fn turn_ended(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    prompt: &str,
    settle_if_delivered: bool,
) -> Result<usize, DaemonError> {
    let record: Option<(i64, i64)> = tx
        .query_row(
            "SELECT through_sequence,delivered FROM agent_cancel_notice_turns \
             WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3",
            params![room, agent, prompt],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sql)?;
    let Some((through_sequence, delivered)) = record else {
        return Ok(0);
    };
    if !settle_if_delivered {
        tx.execute(
            "DELETE FROM agent_cancel_notice_turns \
             WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3",
            params![room, agent, prompt],
        )
        .map_err(sql)?;
        return Ok(0);
    }
    if delivered == 0 {
        tx.execute(
            "UPDATE agent_cancel_notice_turns SET ended=1 \
             WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3",
            params![room, agent, prompt],
        )
        .map_err(sql)?;
        return Ok(0);
    }
    settle_through(tx, room, agent, prompt, through_sequence)
}

/// Drops pending turn-tracking rows when a Room or agent is removed.
pub fn retire_recipient(
    tx: &Transaction<'_>,
    room: &str,
    agent: Option<&str>,
) -> Result<(), DaemonError> {
    match agent {
        Some(agent) => {
            tx.execute(
                "DELETE FROM agent_cancel_notice_turns WHERE room_id=?1 AND agent_id=?2",
                params![room, agent],
            )
            .map_err(sql)?;
        }
        None => {
            tx.execute(
                "DELETE FROM agent_cancel_notice_turns WHERE room_id=?1",
                [room],
            )
            .map_err(sql)?;
        }
    }
    Ok(())
}

/// Formats `<chariox-owner-cancellations>...</chariox-owner-cancellations>` with a fixed upper
/// byte bound: the newest notices in full (chronological order) and any older ones as a single
/// count line.
pub fn render_owner_cancellations_context(summary: &CancellationNoticeSummary) -> Option<String> {
    if summary.total == 0 {
        return None;
    }
    let open = crate::prompt_assembly::OWNER_CANCELLATIONS_OPEN;
    let close = crate::prompt_assembly::OWNER_CANCELLATIONS_CLOSE;
    let base = open.len() + HEADER.len() + 1 + close.len();
    let mut kept = Vec::new();
    let mut kept_bytes = 0usize;
    for event in summary
        .newest
        .iter()
        .rev()
        .take(MAX_FULL_CANCELLATION_NOTICES)
    {
        let line = format_notice_line(event);
        let remaining_older = summary.total.saturating_sub(kept.len() + 1);
        let older_bytes = if remaining_older > 0 {
            older_summary_line(remaining_older).len()
        } else {
            0
        };
        if base + kept_bytes + 1 + line.len() + older_bytes <= MAX_CANCELLATION_CONTEXT_BYTES {
            kept_bytes += 1 + line.len();
            kept.push(line);
        } else {
            break;
        }
    }
    kept.reverse();
    let older_count = summary.total.saturating_sub(kept.len());
    let mut out = String::with_capacity(MAX_CANCELLATION_CONTEXT_BYTES.min(base + kept_bytes + 64));
    out.push_str(open);
    out.push_str(HEADER);
    if older_count > 0 {
        out.push_str(&older_summary_line(older_count));
    }
    for line in &kept {
        out.push('\n');
        out.push_str(line);
    }
    out.push('\n');
    out.push_str(close);
    Some(out)
}

fn older_summary_line(older_count: usize) -> String {
    if older_count == 1 {
        "\nPlus 1 older cancelled work/wait notice.".to_string()
    } else {
        format!("\nPlus {older_count} older cancelled work/wait notices.")
    }
}

fn format_notice_line(event: &InboxEvent) -> String {
    let work_id = event
        .payload
        .get("cancelled_work_id")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            event
                .payload
                .get("wait_work_id")
                .and_then(serde_json::Value::as_str)
        })
        .filter(|s| !s.is_empty())
        .unwrap_or(&event.source_id);
    let work_id = truncate_single_line(work_id, MAX_WORK_ID_BYTES);
    let reason = event
        .payload
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_single_line(s, MAX_REASON_BYTES));
    let message = event
        .payload
        .get("message")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_single_line(s, MAX_MESSAGE_BYTES))
        .unwrap_or_else(|| "Work was cancelled.".to_string());
    match reason {
        Some(reason) => format!("- work {work_id} ({reason}): {message}"),
        None => format!("- work {work_id}: {message}"),
    }
}

fn truncate_single_line(raw: &str, max_bytes: usize) -> String {
    let clean = raw.replace(['\r', '\n'], " ");
    let trimmed = clean.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let mut end = max_bytes.saturating_sub(3);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &trimmed[..end])
}
