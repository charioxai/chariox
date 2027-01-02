// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Peers across kernels, receiving side: the agents of other kernels that follow an agent here,
//! and the outcomes owed to them. An outcome row is written in the same transaction as the
//! settlement it reports, so a turn end is never lost between the ledger and the outbox.
use super::*;

/// The occurrence of a followed agent or room that is gone; the follower's event says so.
pub const SOURCE_LOST_OCCURRENCE: &str = "source-lost-";

/// A follow of an agent reports every turn of its peer, so it outlives the turns it reports; only
/// the loss of the peer (`agent-gone-*`, `source-lost-*`) or an unfollow ends it. A follow of one
/// task ends with that task.
pub fn outlives(
    tx: &Transaction<'_>,
    registration: &Registration,
    occurrence: &str,
) -> Result<bool, DaemonError> {
    let Some(ended) = occurrence.strip_prefix("task-terminal-") else {
        return Ok(false);
    };
    Ok(registration.peer
        && followed_task(tx, &registration.source_id)?.is_none_or(|task| task != ended))
}

/// The task a follow names by its task or prompt id; `None` when it follows an agent. A task id
/// names one task in every room, so a follow from another room finds it too.
pub fn followed_task(tx: &Transaction<'_>, source: &str) -> Result<Option<String>, DaemonError> {
    tx.query_row(
        "SELECT task_id FROM agent_tasks WHERE task_id=?1 OR prompt_id=?1 ORDER BY task_id=?1 DESC LIMIT 1",
        params![source],
        |r| r.get(0),
    )
    .optional()
    .map_err(sql)
}

/// The live follows an agent made in any of its tasks: a follow outlives the turn that made it.
pub fn held_by(db: &Connection, room: &str, agent: &str) -> Result<Vec<Registration>, DaemonError> {
    let mut q = db
        .prepare("SELECT r.payload FROM agent_registrations r JOIN agent_tasks t ON t.task_id=r.task_id WHERE t.room_id=?1 AND t.agent_id=?2 AND json_valid(r.payload) AND COALESCE(json_extract(r.payload,'$.peer'),0)=1 AND COALESCE(json_extract(r.payload,'$.live'),0)=1 ORDER BY r.rowid")
        .map_err(sql)?;
    let rows = q
        .query_map(params![room, agent], |r| r.get::<_, String>(0))
        .map_err(sql)?;
    rows.map(|row| decode(&row.map_err(sql)?)).collect()
}

pub fn initialize(db: &Connection) -> Result<(), DaemonError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS peer_agent_followers(subscription_id TEXT PRIMARY KEY,subscriber_kernel_id TEXT NOT NULL,owner TEXT NOT NULL,target_room TEXT NOT NULL,target_agent TEXT NOT NULL,generation INTEGER NOT NULL,live INTEGER NOT NULL,creator INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX IF NOT EXISTS peer_agent_followers_target ON peer_agent_followers(target_room,target_agent);
        CREATE TABLE IF NOT EXISTS peer_agent_outbox(sequence INTEGER PRIMARY KEY AUTOINCREMENT,delivery_id TEXT NOT NULL UNIQUE,subscription_id TEXT NOT NULL,subscriber_kernel_id TEXT NOT NULL,owner TEXT NOT NULL,target_room TEXT NOT NULL,target_agent TEXT NOT NULL,occurrence_id TEXT NOT NULL,event TEXT NOT NULL,attempts INTEGER NOT NULL,next_attempt_at_ms INTEGER NOT NULL,expires_at_ms INTEGER NOT NULL,public_answer TEXT);",
    )
    .map_err(sql)?;
    // A rollback still filters and prunes by this column. Retire the deadlines
    // of pending deliveries too, including those queued before the upgrade.
    add_column(
        db,
        "peer_agent_outbox",
        "expires_at_ms",
        "INTEGER NOT NULL DEFAULT 9223372036854775807",
    )?;
    db.execute(
        "UPDATE peer_agent_outbox SET expires_at_ms=?1 WHERE expires_at_ms<>?1",
        [i64::MAX],
    )
    .map_err(sql)?;
    // Tables made before outcomes carried the followed agent's answer to its creator.
    add_column(db, "peer_agent_outbox", "public_answer", "TEXT")?;
    add_column(db, "peer_agent_outbox", "owners_consent", "INTEGER")?;
    add_column(
        db,
        "peer_agent_followers",
        "creator",
        "INTEGER NOT NULL DEFAULT 0",
    )
}

fn add_column(db: &Connection, table: &str, column: &str, kind: &str) -> Result<(), DaemonError> {
    let has: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            params![table, column],
            |row| row.get(0),
        )
        .map_err(sql)?;
    if !has {
        db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))
            .map_err(sql)?;
    }
    Ok(())
}

/// One outcome owed to a follower on another kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerOutboxRow {
    pub delivery_id: String,
    pub subscription_id: String,
    pub subscriber_kernel_id: String,
    pub owner: String,
    pub target_room: String,
    pub target_agent: String,
    pub occurrence_id: String,
    pub event: crate::transport::relay_peer_agents::PeerEventKind,
    pub public_answer: Option<serde_json::Value>,
    pub owners_consent: Option<bool>,
    pub attempts: u32,
}

/// What a follow request did: `generation` is the one that now holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerFollowed {
    pub generation: u64,
}

pub fn apply(tx: &Transaction<'_>, op: Operation) -> Result<Outcome, DaemonError> {
    match op {
        Operation::FollowPeer {
            kernel,
            owner,
            subscription,
            room,
            agent,
            generation,
            creator,
        } => {
            let stored: Option<(String, u64)> = tx
                .query_row(
                    "SELECT subscriber_kernel_id,generation FROM peer_agent_followers WHERE subscription_id=?1",
                    params![subscription],
                    |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)),
                )
                .optional()
                .map_err(sql)?;
            match stored {
                // Another kernel's subscription id is not this kernel's to take over.
                Some((other, _)) if other != kernel => {
                    return Err(error("subscription belongs to another kernel"))
                }
                Some((_, held)) if held > generation => {
                    return Ok(Outcome::PeerFollowed(PeerFollowed { generation: held }))
                }
                _ => {}
            }
            // A spawn's follow stays its creator's when the follower subscribes the same peer
            // again; moved to another agent, it is the follow the new request asks for.
            tx.execute(
                "INSERT INTO peer_agent_followers VALUES(?1,?2,?3,?4,?5,?6,1,?7) ON CONFLICT(subscription_id) DO UPDATE SET target_room=excluded.target_room,target_agent=excluded.target_agent,generation=excluded.generation,live=1,creator=CASE WHEN target_room=excluded.target_room AND target_agent=excluded.target_agent THEN MAX(creator,excluded.creator) ELSE excluded.creator END",
                params![subscription, kernel, owner, room, agent, sql_integer(generation)?, creator],
            )
            .map_err(sql)?;
            Ok(Outcome::PeerFollowed(PeerFollowed { generation }))
        }
        Operation::UnfollowPeer {
            kernel,
            subscription,
            generation,
        } => {
            // Only the kernel that follows ends its follow, and never with an older generation.
            let matched = tx.execute(
                "UPDATE peer_agent_followers SET live=0 WHERE subscription_id=?1 AND subscriber_kernel_id=?2 AND generation<=?3",
                params![subscription, kernel, sql_integer(generation)?],
            )
            .map_err(sql)?;
            if matched != 0 {
                tx.execute(
                    "DELETE FROM peer_agent_outbox WHERE subscription_id=?1 AND subscriber_kernel_id=?2",
                    params![subscription, kernel],
                ).map_err(sql)?;
            }
            Ok(Outcome::Saved)
        }
        Operation::PeerSourceLost { room, agent, now } => {
            for follower in live_followers(tx, &room, &agent)? {
                let occurrence = format!("{SOURCE_LOST_OCCURRENCE}{}", follower.subscription);
                owe(
                    tx,
                    &follower,
                    &occurrence,
                    crate::transport::relay_peer_agents::PeerEventKind::SourceLost,
                    None,
                    Some(true),
                    now,
                )?;
                tx.execute(
                    "UPDATE peer_agent_followers SET live=0 WHERE subscription_id=?1",
                    params![follower.subscription],
                )
                .map_err(sql)?;
            }
            Ok(Outcome::Saved)
        }
        Operation::PeerOutboxDelivered { delivery } => {
            tx.execute(
                "DELETE FROM peer_agent_outbox WHERE delivery_id=?1",
                params![delivery],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        Operation::PeerOutboxRetry { delivery, at } => {
            tx.execute(
                "UPDATE peer_agent_outbox SET attempts=attempts+1,next_attempt_at_ms=?2 WHERE delivery_id=?1",
                params![delivery, sql_integer(at)?],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        _ => Err(error("not a peer follow operation")),
    }
}

/// A follower gets the bounded, redacted answer and the reference needed to read the
/// rest. Goal evidence and failure details belong to the creator's receipt.
pub(super) fn follower_answer(answer: &serde_json::Value) -> Option<serde_json::Value> {
    let excerpt = answer.get("excerpt")?.as_str()?;
    if excerpt.is_empty() {
        return None;
    }
    let mut result = serde_json::json!({"excerpt": excerpt});
    for key in [
        "agent_id",
        "prompt_id",
        "task_id",
        "missing_chars",
        "for_a_guest",
    ] {
        if let Some(value) = answer.get(key) {
            result[key] = value.clone();
        }
    }
    Some(result)
}

/// Deliver the same answer to every subscription on a kernel. The receiving kernel
/// chooses the creator's full receipt or the follower's excerpt for each recipient.
pub fn turn_ended(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    occurrence: &str,
    success: bool,
    public_answer: Option<&serde_json::Value>,
    now: u64,
) -> Result<(), DaemonError> {
    let Some(task_id) = occurrence.strip_prefix("task-terminal-") else {
        return Ok(());
    };
    let event = if success {
        crate::transport::relay_peer_agents::PeerEventKind::TurnEnded
    } else {
        crate::transport::relay_peer_agents::PeerEventKind::TurnFailed
    };
    let task_for_a_guest = load(tx, task_id).ok().is_some_and(|t| t.for_a_guest);
    let answer_for_a_guest = public_answer.is_some_and(|a| a["for_a_guest"] == true);
    let owners_consent = Some(!(task_for_a_guest || answer_for_a_guest));
    let creators = creator_kernels(tx, room, agent)?;
    let excerpt = public_answer.and_then(follower_answer);
    for follower in live_followers(tx, room, agent)? {
        let answer = if creators.contains(&follower.kernel) {
            public_answer
        } else {
            excerpt.as_ref()
        };
        owe(
            tx,
            &follower,
            occurrence,
            event,
            answer,
            owners_consent,
            now,
        )?;
    }
    Ok(())
}

/// The kernels that follow `agent` of `room` through the spawn that created it there.
fn creator_kernels(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
) -> Result<std::collections::BTreeSet<String>, DaemonError> {
    let mut q = tx
        .prepare("SELECT DISTINCT subscriber_kernel_id FROM peer_agent_followers WHERE target_room=?1 AND target_agent=?2 AND live=1 AND creator=1")
        .map_err(sql)?;
    let kernels = q
        .query_map(params![room, agent], |r| r.get::<_, String>(0))
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    Ok(kernels)
}

struct Follower {
    subscription: String,
    kernel: String,
    owner: String,
    room: String,
    agent: String,
}

fn live_followers(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
) -> Result<Vec<Follower>, DaemonError> {
    let mut q = tx
        .prepare("SELECT subscription_id,subscriber_kernel_id,owner FROM peer_agent_followers WHERE target_room=?1 AND target_agent=?2 AND live=1")
        .map_err(sql)?;
    let rows = q
        .query_map(params![room, agent], |r| {
            Ok(Follower {
                subscription: r.get(0)?,
                kernel: r.get(1)?,
                owner: r.get(2)?,
                room: room.into(),
                agent: agent.into(),
            })
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    Ok(rows)
}

fn owe(
    tx: &Transaction<'_>,
    follower: &Follower,
    occurrence: &str,
    event: crate::transport::relay_peer_agents::PeerEventKind,
    public_answer: Option<&serde_json::Value>,
    owners_consent: Option<bool>,
    now: u64,
) -> Result<(), DaemonError> {
    let event = serde_json::to_value(event)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| error("peer event kind"))?;
    tx.execute(
        "INSERT INTO peer_agent_outbox(delivery_id,subscription_id,subscriber_kernel_id,owner,target_room,target_agent,occurrence_id,event,attempts,next_attempt_at_ms,expires_at_ms,public_answer,owners_consent) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?10,?11,?12) ON CONFLICT(delivery_id) DO NOTHING",
        params![
            format!("{}:{occurrence}", follower.subscription),
            follower.subscription,
            follower.kernel,
            follower.owner,
            follower.room,
            follower.agent,
            occurrence,
            event,
            sql_integer(now)?,
            i64::MAX,
            public_answer.map(encode).transpose()?,
            owners_consent.map(i64::from),
        ],
    )
    .map_err(sql)?;
    Ok(())
}

impl DurableKernelStateStore {
    /// Outcomes due by `due_by`, oldest first. A disconnected subscriber keeps its place.
    pub fn peer_agent_outbox_due(&self, due_by: u64) -> Result<Vec<PeerOutboxRow>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.peer_outbox")?;
        let mut q = db
            .prepare("SELECT delivery_id,subscription_id,subscriber_kernel_id,owner,target_room,target_agent,occurrence_id,event,attempts,public_answer,owners_consent FROM peer_agent_outbox WHERE next_attempt_at_ms<=?1 ORDER BY sequence LIMIT 256")
            .map_err(sql)?;
        let rows = q
            .query_map([sql_integer(due_by)?], |r| {
                Ok((
                    PeerOutboxRow {
                        delivery_id: r.get(0)?,
                        subscription_id: r.get(1)?,
                        subscriber_kernel_id: r.get(2)?,
                        owner: r.get(3)?,
                        target_room: r.get(4)?,
                        target_agent: r.get(5)?,
                        occurrence_id: r.get(6)?,
                        event: crate::transport::relay_peer_agents::PeerEventKind::TurnEnded,
                        public_answer: None,
                        owners_consent: r.get::<_, Option<i64>>(10)?.map(|v| v != 0),
                        attempts: r.get::<_, i64>(8)?.try_into().unwrap_or(u32::MAX),
                    },
                    r.get::<_, String>(7)?,
                    r.get::<_, Option<String>>(9)?,
                ))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        rows.into_iter()
            .map(|(mut row, event, public_answer)| {
                row.event = serde_json::from_value(serde_json::Value::String(event))
                    .map_err(|_| error("corrupt peer outcome event"))?;
                row.public_answer = public_answer.map(|v| decode(&v)).transpose()?;
                Ok(row)
            })
            .collect()
    }

    /// The agents here that agents of other kernels still follow.
    pub fn peer_followed_agents(&self) -> Result<Vec<(String, String)>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.peer_followers")?;
        let mut q = db
            .prepare(
                "SELECT DISTINCT target_room,target_agent FROM peer_agent_followers WHERE live=1",
            )
            .map_err(sql)?;
        let rows = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// A registration by its id, whichever task holds it.
    pub fn agent_registration(&self, id: &str) -> Result<Option<Registration>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.registration")?;
        db.query_row(
            "SELECT payload FROM agent_registrations WHERE id=?1",
            params![id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(sql)?
        .map(|payload| decode(&payload))
        .transpose()
    }

    /// The live follows held here of agents in other rooms, here or on other kernels.
    pub fn live_peer_registrations(&self) -> Result<Vec<Registration>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.registration")?;
        let mut q = db
            .prepare("SELECT payload FROM agent_registrations")
            .map_err(sql)?;
        let payloads = q
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        let mut live = Vec::new();
        for payload in payloads {
            let registration: Registration = decode(&payload)?;
            if registration.peer && registration.live {
                live.push(registration);
            }
        }
        Ok(live)
    }

    /// Whether `occurrence` of `source` was already recorded in `room`.
    pub fn agent_source_occurred(
        &self,
        room: &str,
        source: &str,
        occurrence: &str,
    ) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.source_occurrences")?;
        db.query_row(
            "SELECT 1 FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3",
            params![room, source, occurrence],
            |_| Ok(()),
        )
        .optional()
        .map(|found| found.is_some())
        .map_err(sql)
    }

    /// The public answer recorded with `occurrence` of `source` in `room`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn agent_source_occurrence_answer(
        &self,
        room: &str,
        source: &str,
        occurrence: &str,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.source_occurrences")?;
        let answer: Option<Option<String>> = db
            .query_row(
                "SELECT public_answer FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3",
                params![room, source, occurrence],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        answer.flatten().map(|v| decode(&v)).transpose()
    }

    /// The newest source occurrence so far: a follow that starts now hears only of later ones.
    /// Reads both the live table and `sqlite_sequence` so pruning old terminal occurrences never
    /// lets the cursor regress backward.
    pub fn agent_source_cursor(&self) -> Result<u64, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.source_occurrences")?;
        let sequence: i64 = db
            .query_row(
                "SELECT MAX(
                    COALESCE((SELECT MAX(sequence) FROM agent_source_occurrences), 0),
                    COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'agent_source_occurrences'), 0)
                 )",
                [],
                |r| r.get(0),
            )
            .map_err(sql)?;
        u64::try_from(sequence).map_err(|_| error("corrupt source sequence"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    fn followed_answers(count: u64) -> Fixture {
        let f = Fixture::new();
        f.apply(Operation::FollowPeer {
            kernel: "remote".into(),
            owner: "owner".into(),
            subscription: "sub".into(),
            room: "room".into(),
            agent: "agent".into(),
            generation: 2,
            creator: true,
        });
        {
            let mut db = Connection::open(f.root.join("state.sqlite")).unwrap();
            let tx = db.transaction().unwrap();
            for n in 1..=count {
                turn_ended(
                    &tx,
                    "room",
                    "agent",
                    &format!("task-terminal-{n}"),
                    true,
                    Some(&serde_json::json!({"answer":n})),
                    n,
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        f
    }

    // Exercise the previous release's SQL against the upgraded file, including its
    // mandatory expiry on insert and both uses of that column during delivery.
    fn insert_v012(db: &Connection, id: &str, expires: i64) {
        db.execute(
            "INSERT INTO peer_agent_outbox(delivery_id,subscription_id,subscriber_kernel_id,owner,target_room,target_agent,occurrence_id,event,attempts,next_attempt_at_ms,expires_at_ms,public_answer) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?10,?11) ON CONFLICT(delivery_id) DO NOTHING",
            params![id, "sub", "remote", "owner", "room", "agent", id, "turn_ended", 1, expires, r#"{"answer":1}"#],
        ).unwrap();
    }

    fn check_rollback(f: &Fixture) {
        let path = f.root.join("state.sqlite");
        {
            let mut db = Connection::open(&path).unwrap();
            initialize(&db).unwrap();
            let tx = db.transaction().unwrap();
            turn_ended(
                &tx,
                "room",
                "agent",
                "task-terminal-2",
                true,
                Some(&serde_json::json!({"answer":2})),
                2,
            )
            .unwrap();
            tx.commit().unwrap();
            let before = db.total_changes();
            initialize(&db).unwrap();
            assert_eq!(db.total_changes(), before);
        }
        let answers = f.store.peer_agent_outbox_due(3).unwrap();
        assert_eq!(answers.len(), 2);
        assert_eq!(
            answers[0].public_answer,
            Some(serde_json::json!({"answer":1}))
        );
        let db = Connection::open(path).unwrap();
        let now = i64::MAX - 1;
        assert_eq!(
            db.execute(
                "DELETE FROM peer_agent_outbox WHERE expires_at_ms<=?1",
                [now]
            )
            .unwrap(),
            0
        );
        insert_v012(&db, "after", i64::MAX);
        let mut read = db.prepare("SELECT delivery_id,subscription_id,subscriber_kernel_id,owner,target_room,target_agent,occurrence_id,event,attempts,public_answer FROM peer_agent_outbox WHERE next_attempt_at_ms<=?1 AND expires_at_ms>?2 ORDER BY sequence LIMIT 256").unwrap();
        let rows = read
            .query_map([now, now], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(9)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                ("before".to_string(), r#"{"answer":1}"#.to_string()),
                (
                    "sub:task-terminal-2".to_string(),
                    r#"{"answer":2}"#.to_string()
                ),
                ("after".to_string(), r#"{"answer":1}"#.to_string())
            ]
        );
    }

    #[test]
    fn v012_outbox_stays_deliverable_after_upgrade_and_rollback() {
        let f = followed_answers(0);
        {
            let db = Connection::open(f.root.join("state.sqlite")).unwrap();
            db.execute_batch("DROP TABLE peer_agent_outbox;
                CREATE TABLE IF NOT EXISTS peer_agent_outbox(sequence INTEGER PRIMARY KEY AUTOINCREMENT,delivery_id TEXT NOT NULL UNIQUE,subscription_id TEXT NOT NULL,subscriber_kernel_id TEXT NOT NULL,owner TEXT NOT NULL,target_room TEXT NOT NULL,target_agent TEXT NOT NULL,occurrence_id TEXT NOT NULL,event TEXT NOT NULL,attempts INTEGER NOT NULL,next_attempt_at_ms INTEGER NOT NULL,expires_at_ms INTEGER NOT NULL,public_answer TEXT);").unwrap();
            insert_v012(&db, "before", 1);
        }
        check_rollback(&f);
    }

    #[test]
    fn trial_outbox_without_expiry_is_repaired_for_rollback() {
        let f = followed_answers(1);
        {
            let db = Connection::open(f.root.join("state.sqlite")).unwrap();
            if db
                .prepare("SELECT expires_at_ms FROM peer_agent_outbox")
                .is_ok()
            {
                db.execute_batch("ALTER TABLE peer_agent_outbox DROP COLUMN expires_at_ms")
                    .unwrap();
            }
            db.execute("UPDATE peer_agent_outbox SET delivery_id='before'", [])
                .unwrap();
        }
        check_rollback(&f);
    }

    #[test]
    fn row2615_peer_retains_earliest_undelivered_answer_past_one_thousand() {
        let f = followed_answers(1001);
        let rows = f.store.peer_agent_outbox_due(1001).unwrap();
        assert_eq!(rows[0].public_answer, Some(serde_json::json!({"answer":1})));
    }

    #[test]
    fn row2615_peer_retries_after_a_day_until_delivery_or_matching_unfollow() {
        let f = followed_answers(2);
        let later = 48 * 60 * 60 * 1000;
        let due = || f.store.peer_agent_outbox_due(later).unwrap();
        let delivery = "sub:task-terminal-1".to_string();
        f.apply(Operation::PeerOutboxRetry {
            delivery: delivery.clone(),
            at: later,
        });
        assert_eq!(due().len(), 2);
        f.apply(Operation::PeerOutboxDelivered { delivery });
        let unfollow = |kernel: &str, generation| {
            f.apply(Operation::UnfollowPeer {
                kernel: kernel.into(),
                subscription: "sub".into(),
                generation,
            })
        };
        unfollow("remote", 1);
        unfollow("another", 2);
        assert_eq!(due().len(), 1);
        unfollow("remote", 2);
        assert!(due().is_empty());
    }
}
