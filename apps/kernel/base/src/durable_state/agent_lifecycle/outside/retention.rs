// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11: bounded inboxes retain a gap per source kernel.
use super::*;
use std::collections::BTreeMap;

/// Keep the ending receipt for a day, and longer while delivery or cleanup is pending.
const ENDED_RETENTION_MS: u64 = 24 * 60 * 60 * 1000;

struct Dropped {
    sequence: u64,
    event: OutsideEvent,
    from: u64,
    to: u64,
    count: u64,
}

pub fn bound(tx: &Transaction<'_>, part: &mut Part, limit: usize) -> Result<(), DaemonError> {
    // Only appends after the last count add rows, and each takes a higher inbox sequence.
    if part.counted.is_some_and(|counted| {
        counted.rows + part.latest.saturating_sub(counted.at) <= limit as u64
    }) {
        return Ok(());
    }
    let count: i64 = tx
        .query_row(
            "SELECT count(*) FROM agent_inbox WHERE room_id='' AND agent_id=?1
             AND json_extract(payload,'$.type') IS NOT 'interaction'",
            [&part.id],
            |row| row.get(0),
        )
        .map_err(sql)?;
    let count = usize::try_from(count).map_err(|_| error("invalid inbox row count"))?;
    if count <= limit {
        part.counted = Some(CountedInbox {
            at: part.latest,
            rows: count as u64,
        });
        return Ok(());
    }
    // A full inbox is trimmed with headroom, so it is not counted and trimmed again on
    // every following event.
    let target = limit - limit / 16;
    let mut drop_count = count - target + 1;
    let (groups, last, health_floor, retained) = loop {
        let mut query = tx
            .prepare(
                "SELECT sequence,payload FROM agent_inbox WHERE room_id='' AND agent_id=?1
             AND json_extract(payload,'$.type') IS NOT 'interaction'
             ORDER BY sequence LIMIT ?2",
            )
            .map_err(sql)?;
        let rows = query
            .query_map(params![part.id, drop_count as i64], |row| {
                Ok((cursor_from_row(row)?, row.get::<_, String>(1)?))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        let mut groups: BTreeMap<String, Dropped> = BTreeMap::new();
        let mut health_only = BTreeMap::new();
        let last = rows
            .last()
            .ok_or_else(|| error("inbox retention range missing"))?
            .0;
        for (sequence, payload) in rows {
            let event = read_event(&payload)?;
            // Health is observed by the home kernel, outside the source's
            // sequence space. It advances cursor coverage, not source loss.
            if matches!(event.value, OutsideEventValue::KernelHealth { .. }) {
                if let Some(group) = groups.get_mut(&event.kernel) {
                    group.sequence = sequence;
                } else {
                    health_only.insert(event.kernel, sequence);
                }
                continue;
            }
            health_only.remove(&event.kernel);
            let source = if event.cursor == 0 {
                sequence
            } else {
                event.cursor
            };
            let (from, to, count) = match event.value {
                OutsideEventValue::Gap {
                    dropped, from, to, ..
                } => (from, to, dropped),
                _ => (source, source, 1),
            };
            match groups.get_mut(&event.kernel) {
                Some(group) => {
                    group.sequence = sequence;
                    group.from = group.from.min(from);
                    group.to = group.to.max(to);
                    group.count += count;
                }
                None => {
                    groups.insert(
                        event.kernel.clone(),
                        Dropped {
                            sequence,
                            event,
                            from,
                            to,
                            count,
                        },
                    );
                }
            }
        }
        let retained = count - drop_count + groups.len();
        if retained <= target {
            // A health-only kernel has no source gap to carry its lost transition.
            let health_floor = health_only.into_values().max().unwrap_or(0);
            break (groups, last, health_floor, retained);
        }
        if drop_count == count {
            return Err(error(
                "test inbox limit must retain a gap for every followed kernel",
            ));
        }
        drop_count = (drop_count + retained - target).min(count);
    };
    tx.execute(
        "DELETE FROM agent_inbox WHERE room_id='' AND agent_id=?1 AND sequence<=?2
         AND json_extract(payload,'$.type') IS NOT 'interaction'",
        params![part.id, sql_integer(last)?],
    )
    .map_err(sql)?;
    let floor = groups
        .values()
        .map(|group| group.sequence.saturating_sub(1))
        .min()
        .unwrap_or(last)
        .max(health_floor);
    for group in groups.into_values() {
        let mut event = group.event;
        event.cursor = group.sequence;
        event.value = OutsideEventValue::Gap {
            kernel: event.kernel.clone(),
            dropped: group.count,
            from: group.from,
            to: group.to,
        };
        event.summary = format!(
            "{} events dropped; resync this kernel's followed targets",
            group.count
        );
        event.agent_id = None;
        event.refs = Default::default();
        // A gap occupies the source's last removed sequence, before every retained event.
        tx.execute("INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(?1,'',?2,?3,?4,?5)",params![sql_integer(group.sequence)?,part.id,event.kernel,format!("gap-{}",group.sequence),stored_event(&event)?]).map_err(sql)?;
    }
    // An earlier question must still be reachable after later status events
    // turn into a gap, including when a reader resumes from the oldest cursor.
    let first_decision = tx
        .query_row(
            "SELECT sequence FROM agent_inbox WHERE room_id='' AND agent_id=?1
             AND json_extract(payload,'$.type')='interaction' ORDER BY sequence LIMIT 1",
            [&part.id],
            cursor_from_row,
        )
        .optional()
        .map_err(sql)?;
    let floor = first_decision.map_or(floor, |first| floor.min(first.saturating_sub(1)));
    part.floor = part.floor.max(floor);
    part.counted = Some(CountedInbox {
        at: part.latest,
        rows: retained as u64,
    });
    Ok(())
}

/// Unread notifications are dropped 7 days after their occurrence (their deadline), and the
/// holder is told once, with a gap, how many it lost. Decision references stay until
/// acknowledgement and do not count toward the transient inbox limit.
pub fn expire_notifications(tx: &Transaction<'_>, now_ms: u64) -> Result<(), DaemonError> {
    let expired: Vec<(String, u64)> = tx
        .prepare("SELECT agent_id,sequence FROM agent_inbox INDEXED BY agent_inbox_notification_deadline WHERE room_id='' AND json_extract(payload,'$.type')='notification' AND json_extract(payload,'$.value.deadline_ms')<=?1 ORDER BY agent_id,sequence")
        .map_err(sql)?
        .query_map([sql_integer(now_ms)?], |row| {
            let sequence: i64 = row.get(1)?;
            let sequence = u64::try_from(sequence)
                .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(1, sequence))?;
            Ok((row.get::<_, String>(0)?, sequence))
        })
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    let mut rest = expired.as_slice();
    while let Some((id, _)) = rest.first() {
        let count = rest.iter().take_while(|(other, _)| other == id).count();
        let (group, tail) = rest.split_at(count);
        rest = tail;
        let Some(mut part) = read(tx, id)? else {
            continue;
        };
        // An ended part cannot publish an expiry notice. Keep its unread rows.
        if part.ended.is_some() {
            continue;
        }
        for (_, sequence) in group {
            tx.execute(
                "DELETE FROM agent_inbox WHERE room_id='' AND agent_id=?1 AND sequence=?2",
                params![id, sql_integer(*sequence)?],
            )
            .map_err(sql)?;
        }
        let (kernel, machine) = identity(tx)?.unwrap_or_else(|| ("local".into(), String::new()));
        let dropped = group.len() as u64;
        let event = OutsideEvent {
            cursor: 0,
            kernel: kernel.clone(),
            machine,
            session_id: String::new(),
            agent_id: None,
            value: OutsideEventValue::Gap {
                kernel,
                dropped,
                from: group[0].1,
                to: group[group.len() - 1].1,
            },
            summary: format!(
                "{dropped} notifications expired unread after 7 days; read their sources again"
            ),
            at_ms: now_ms,
            refs: Default::default(),
        };
        let occurrence = format!("expired-{}", part.latest + 1);
        append(tx, &mut part, &occurrence, &event)?;
        put(tx, &part)?;
    }
    Ok(())
}

/// Acknowledging the last unread row and finishing remote cleanup allow the part to expire.
pub fn prune_ended(tx: &Transaction<'_>, now_ms: u64) -> Result<(), DaemonError> {
    for part in parts(tx)? {
        let expired = part
            .ended_at_ms
            .is_some_and(|at| now_ms.saturating_sub(at) >= ENDED_RETENTION_MS);
        if part.ended.is_none() || !expired || !part.cleanup_targets.is_empty() {
            continue;
        }
        tx.execute(
            "DELETE FROM agent_outside_subscriptions WHERE id=?1
             AND NOT EXISTS (SELECT 1 FROM agent_inbox WHERE room_id='' AND agent_id=?1)",
            [&part.id],
        )
        .map_err(sql)?;
    }
    Ok(())
}
