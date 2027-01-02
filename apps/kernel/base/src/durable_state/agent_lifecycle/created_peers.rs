//! Peers a room agent created in other rooms (on this kernel or another) and the agents that
//! made them. The link is written when the peer is created and removed when the peer has been
//! deleted after its creator ended, so a restart in between still finishes the deletes.
use super::*;

pub fn initialize(db: &Connection) -> Result<(), DaemonError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS created_peers(creator_room TEXT NOT NULL,creator_agent TEXT NOT NULL,kernel TEXT NOT NULL,peer TEXT NOT NULL,created_at_ms INTEGER NOT NULL,PRIMARY KEY(creator_agent,kernel,peer));",
    )
    .map_err(sql)
}

/// One peer an agent created. `kernel` is empty for a room of this kernel; `peer` is the new
/// agent's id there, or the spawn request id for a peer on another kernel, whose agent id and
/// room the creator may never have learned (a lost answer, a room renamed since).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedPeer {
    pub creator_room: String,
    pub creator_agent: String,
    pub kernel: String,
    pub peer: String,
    pub created_at_ms: u64,
}

/// The follow a spawn on another kernel takes for its creator's task: named by the call and the
/// task, so a retry in the same turn asks for the same follow.
pub fn spawn_follow_id(request_id: &str, task: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(serde_json::json!([request_id, task]).to_string());
    let hex: String = digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("follow-{hex}")
}

/// Whether `agent` of `room` hears the ends of `source` as the agent that created that peer on
/// another kernel: one of its live follows of it is the one its spawn took. All its tasks then
/// hear the same end alike, so they share one receipt. Only follows that read count: a task whose
/// follows do not is quarantined where its sources settle, and must not stop the others.
pub(super) fn hearing(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    source: &str,
    pending: Option<&Registration>,
) -> Result<super::transitions::EndHeardBy, DaemonError> {
    use super::transitions::EndHeardBy;
    let mut created = false;
    let mut followed = false;
    let mut register = |reg: &Registration| -> Result<(), DaemonError> {
        if reg.peer && reg.live && reg.source_id == source {
            if is_creator_follow(tx, agent, reg)? {
                created = true;
            } else if reg.obligation_id.is_none() {
                followed = true;
            }
        }
        Ok(())
    };
    if let Some(reg) = pending {
        register(reg)?;
    }
    let mut q = tx
        .prepare("SELECT DISTINCT r.task_id FROM agent_registrations r JOIN agent_tasks t ON t.task_id=r.task_id WHERE t.room_id=?1 AND t.agent_id=?2 AND r.source_id=?3")
        .map_err(sql)?;
    let tasks = q
        .query_map(params![room, agent, source], |r| r.get::<_, String>(0))
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    for task in tasks {
        let Ok(held) = super::registrations(tx, &task) else {
            continue;
        };
        for registration in held {
            register(&registration)?;
        }
    }
    Ok(match (created, followed) {
        (true, true) => EndHeardBy::CreatorAndFollower,
        (true, false) => EndHeardBy::Creator,
        _ => EndHeardBy::Follower,
    })
}

/// Whether `registration` is the follow `agent` took when it created that peer on another
/// kernel: such a peer reports its end with its answer, as a child does.
pub fn is_creator_follow(
    tx: &Transaction<'_>,
    agent: &str,
    registration: &Registration,
) -> Result<bool, DaemonError> {
    let mut q = tx
        .prepare("SELECT peer FROM created_peers WHERE creator_agent=?1 AND kernel<>''")
        .map_err(sql)?;
    let requests = q
        .query_map(params![agent], |r| r.get::<_, String>(0))
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    Ok(requests
        .iter()
        .any(|request| spawn_follow_id(request, &registration.task_id) == registration.id))
}

pub fn apply(tx: &Transaction<'_>, op: Operation) -> Result<Outcome, DaemonError> {
    match op {
        Operation::RecordCreatedPeer { peer } => {
            let inserted = tx
                .execute(
                    "INSERT OR IGNORE INTO created_peers VALUES(?1,?2,?3,?4,?5)",
                    params![
                        peer.creator_room,
                        peer.creator_agent,
                        peer.kernel,
                        peer.peer,
                        sql_integer(peer.created_at_ms)?
                    ],
                )
                .map_err(sql)?;
            Ok(Outcome::CreatedPeerRecorded {
                inserted: inserted > 0,
            })
        }
        Operation::ReleaseCreatedPeer { peer } => {
            tx.execute(
                "DELETE FROM created_peers WHERE creator_agent=?1 AND kernel=?2 AND peer=?3",
                params![peer.creator_agent, peer.kernel, peer.peer],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        _ => Err(error("not a created peer operation")),
    }
}

impl DurableKernelStateStore {
    /// Every link not yet released, oldest first.
    pub fn created_peers(&self) -> Result<Vec<CreatedPeer>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.created_peers")?;
        let mut q = db
            .prepare("SELECT creator_room,creator_agent,kernel,peer,created_at_ms FROM created_peers ORDER BY created_at_ms,creator_agent,peer")
            .map_err(sql)?;
        let rows = q
            .query_map([], |r| {
                Ok(CreatedPeer {
                    creator_room: r.get(0)?,
                    creator_agent: r.get(1)?,
                    kernel: r.get(2)?,
                    peer: r.get(3)?,
                    created_at_ms: r.get::<_, i64>(4)?.try_into().unwrap_or(0),
                })
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }
}
