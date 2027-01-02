//! Reconcile historical Rooms before checkpoints become live-only state.

use std::collections::BTreeMap;

use super::*;
use crate::durable_state::{DurableStateSnapshot, DurableWriteOperation, ReplayFailure};

const RECEIPT: &str = "retired_sessions_backfill";

fn error(message: impl ToString) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "durable_state.backfill_retired_sessions",
        message: message.to_string(),
    }
}

impl DurableKernelStateStore {
    pub fn backfill_retired_sessions(
        &self,
        owner: &str,
        snapshot: Option<&DurableStateSnapshot>,
    ) -> Result<(), ReplayFailure> {
        self.backfill_retired_sessions_with_mode(owner, snapshot, false)
    }

    pub fn backfill_retired_sessions_with_mode(
        &self,
        owner: &str,
        snapshot: Option<&DurableStateSnapshot>,
        resilient: bool,
    ) -> Result<(), ReplayFailure> {
        let mut records = BTreeMap::new();
        let mut set_aside_during_backfill = false;
        let latest_sequence = self
            .latest_event_sequence()?
            .max(snapshot.map_or(0, |snapshot| snapshot.sequence));
        let verified_sequence;
        {
            let connection = self.lock_connection("durable_state.backfill_retired_sessions")?;
            let receipt: Option<String> = connection
                .query_row(
                    "SELECT metadata_value FROM durable_state_metadata
                     WHERE owner_id=?1 AND metadata_key=?2",
                    params![owner, RECEIPT],
                    |row| row.get(0),
                )
                .optional()
                .map_err(error)?;
            // A predecessor can append lifecycle events without maintaining
            // the index or receipt. Trust only the prefix we reconciled.
            verified_sequence = match receipt.as_deref() {
                None | Some("verified") => None,
                Some(value) => match value.parse::<u64>() {
                    Ok(seq) => Some(seq),
                    Err(_) if resilient => {
                        self.startup_set_aside().record(
                            "retired_sessions",
                            "metadata_receipt",
                            None,
                            false,
                            false,
                            false,
                        );
                        set_aside_during_backfill = true;
                        None
                    }
                    Err(parse_error) => return Err(error(parse_error).into()),
                },
            }
            .filter(|sequence| *sequence <= latest_sequence);
            if verified_sequence == Some(latest_sequence) {
                return Ok(());
            }
            // Existing indexed records survive newer live-only checkpoints.
            let mut query = connection
                .prepare("SELECT session_id, payload FROM retired_sessions WHERE owner_id=?1")
                .map_err(error)?;
            let rows = query
                .query_map([owner], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(error)?;
            for row in rows {
                let (session_id, payload) = row.map_err(error)?;
                match decode(payload) {
                    Ok(session) => {
                        records.insert(session.id().to_string(), session);
                    }
                    Err(_) if resilient => {
                        self.startup_set_aside().record(
                            "retired_sessions",
                            "retired_session",
                            Some(&session_id),
                            false,
                            true,
                            false,
                        );
                        set_aside_during_backfill = true;
                    }
                    Err(decode_error) => return Err(decode_error.into()),
                }
            }
        }
        let mut cursor = verified_sequence.unwrap_or(0);
        let mut checkpoint_applied = snapshot.is_none_or(|snapshot| {
            verified_sequence.is_some_and(|sequence| snapshot.sequence <= sequence)
        });
        loop {
            if resilient {
                let events = self.load_resilient_replay_events_after_batch(cursor, 512)?;
                if events.is_empty() {
                    break;
                }
                for loaded in events {
                    let event_sequence = loaded.sequence();
                    if !checkpoint_applied
                        && snapshot.is_some_and(|snapshot| event_sequence > snapshot.sequence)
                    {
                        let snapshot = snapshot.expect("checkpoint exists");
                        if apply_checkpoint_resilient(
                            &mut records,
                            owner,
                            snapshot,
                            self.startup_set_aside(),
                        ) {
                            set_aside_during_backfill = true;
                        }
                        checkpoint_applied = true;
                    }
                    cursor = event_sequence;
                    let mut event = match loaded {
                        crate::durable_state::ResilientReplayEvent::Valid(event) => event,
                        crate::durable_state::ResilientReplayEvent::CorruptJson {
                            kind,
                            subject_id,
                            ..
                        } => {
                            if matches!(
                                kind.as_str(),
                                "session.created"
                                    | "session.updated"
                                    | "session.ended"
                                    | "session.deleted"
                                    | "sessions.updated"
                            ) {
                                let (missed_closure, missed_access) =
                                    crate::durable_state::startup_set_aside::classify_durable_event_failure(&kind);
                                self.startup_set_aside().record(
                                    "retired_sessions_backfill",
                                    &kind,
                                    subject_id.as_deref(),
                                    false,
                                    missed_closure,
                                    missed_access,
                                );
                                set_aside_during_backfill = true;
                            }
                            continue;
                        }
                    };
                    event.discard_queued_message_projections();
                    if apply_backfill_event_resilient(
                        &mut records,
                        owner,
                        &event,
                        self.startup_set_aside(),
                    ) {
                        set_aside_during_backfill = true;
                    }
                }
            } else {
                let events = self.load_replay_events_after_batch(cursor, 512)?;
                if events.is_empty() {
                    break;
                }
                for mut event in events {
                    if !checkpoint_applied
                        && snapshot.is_some_and(|snapshot| event.sequence > snapshot.sequence)
                    {
                        let snapshot = snapshot.expect("checkpoint exists");
                        apply_checkpoint(&mut records, owner, snapshot).map_err(|error| {
                            ReplayFailure::at_snapshot(snapshot.sequence, error)
                        })?;
                        checkpoint_applied = true;
                    }
                    cursor = event.sequence;
                    event.discard_queued_message_projections();
                    let result = if matches!(
                        event.kind.as_str(),
                        "session.created" | "session.updated" | "session.ended" | "session.deleted"
                    ) {
                        if let Some(payload) = event.payload.get("session") {
                            apply_session(
                                &mut records,
                                owner,
                                payload,
                                event.kind == "session.deleted",
                            )
                        } else {
                            Ok(())
                        }
                    } else if event.kind == "sessions.updated" {
                        event
                            .payload
                            .get("sessions")
                            .and_then(serde_json::Value::as_array)
                            .into_iter()
                            .flatten()
                            .try_for_each(|payload| {
                                apply_session(&mut records, owner, payload, false)
                            })
                    } else {
                        Ok(())
                    };
                    result.map_err(|error| {
                        ReplayFailure::at_event(event.kind, event.event_id, event.sequence, error)
                    })?;
                }
            }
        }
        if !checkpoint_applied {
            let snapshot = snapshot.expect("checkpoint exists");
            if resilient {
                if apply_checkpoint_resilient(
                    &mut records,
                    owner,
                    snapshot,
                    self.startup_set_aside(),
                ) {
                    set_aside_during_backfill = true;
                }
            } else {
                apply_checkpoint(&mut records, owner, snapshot)
                    .map_err(|error| ReplayFailure::at_snapshot(snapshot.sequence, error))?;
            }
        }
        if resilient && (set_aside_during_backfill || self.has_startup_set_aside_records()) {
            // Row 3248: never overwrite retired_sessions or advance the backfill receipt
            // past records that were set aside at startup.
            return Ok(());
        }
        let records = records
            .into_values()
            .map(|session| {
                Ok((
                    session.id().to_string(),
                    session.project_id().to_string(),
                    serde_json::to_string(&session).map_err(error)?,
                ))
            })
            .collect::<Result<Vec<_>, DaemonError>>()?;
        // The rows and verified log position commit together. A failed startup
        // can retry; later boots reconcile only the suffix, so older checkpoints
        // cannot overwrite subsequent restores or deletes.
        self.writer
            .execute(DurableWriteOperation::RetiredSessionBackfill {
                owner_id: owner.to_string(),
                records,
                sequence: latest_sequence,
            })?;
        Ok(())
    }
}

fn apply_checkpoint_resilient(
    records: &mut BTreeMap<String, RuntimeSession>,
    owner: &str,
    snapshot: &DurableStateSnapshot,
    set_aside: &crate::durable_state::StartupSetAsideStore,
) -> bool {
    let mut skipped = false;
    for payload in snapshot
        .payload
        .get("sessions")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        if apply_session(records, owner, payload, false).is_err() {
            let room_id = payload.get("id").and_then(serde_json::Value::as_str);
            set_aside.record(
                "retired_sessions_backfill",
                "snapshot.session",
                room_id,
                false,
                false,
                false,
            );
            skipped = true;
        }
    }
    skipped
}

fn apply_backfill_event_resilient(
    records: &mut BTreeMap<String, RuntimeSession>,
    owner: &str,
    event: &crate::durable_state::DurableStateEvent,
    set_aside: &crate::durable_state::StartupSetAsideStore,
) -> bool {
    let mut skipped = false;
    let (missed_closure, missed_access) =
        crate::durable_state::startup_set_aside::classify_durable_event_failure(&event.kind);
    if matches!(
        event.kind.as_str(),
        "session.created" | "session.updated" | "session.ended" | "session.deleted"
    ) {
        if let Some(payload) = event.payload.get("session") {
            if apply_session(records, owner, payload, event.kind == "session.deleted").is_err() {
                let room_id = crate::durable_state::startup_set_aside::extract_event_room_id(
                    &event.kind,
                    event.subject_id.as_deref(),
                    Some(&event.payload),
                );
                set_aside.record(
                    "retired_sessions_backfill",
                    &event.kind,
                    room_id.as_deref(),
                    false,
                    missed_closure,
                    missed_access,
                );
                skipped = true;
            }
        }
    } else if event.kind == "sessions.updated" {
        for payload in event
            .payload
            .get("sessions")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            if apply_session(records, owner, payload, false).is_err() {
                let room_id = payload.get("id").and_then(serde_json::Value::as_str);
                set_aside.record(
                    "retired_sessions_backfill",
                    &event.kind,
                    room_id,
                    false,
                    missed_closure,
                    missed_access,
                );
                skipped = true;
            }
        }
    }
    skipped
}

fn apply_checkpoint(
    records: &mut BTreeMap<String, RuntimeSession>,
    owner: &str,
    snapshot: &DurableStateSnapshot,
) -> Result<(), DaemonError> {
    for payload in snapshot
        .payload
        .get("sessions")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        apply_session(records, owner, payload, false)?;
    }
    Ok(())
}

fn apply_session(
    records: &mut BTreeMap<String, RuntimeSession>,
    owner: &str,
    payload: &serde_json::Value,
    deleted: bool,
) -> Result<(), DaemonError> {
    if payload
        .get("host_daemon_id")
        .and_then(serde_json::Value::as_str)
        != Some(owner)
    {
        return Ok(());
    }
    let session: RuntimeSession = serde_json::from_value(payload.clone()).map_err(error)?;
    if !deleted && session.status() == SessionStatus::Ended {
        records.insert(session.id().to_string(), session);
    } else {
        records.remove(session.id());
    }
    Ok(())
}

pub fn commit_backfill(
    transaction: &Transaction<'_>,
    owner: &str,
    records: &[(String, String, String)],
    sequence: u64,
) -> rusqlite::Result<u64> {
    transaction.execute("DELETE FROM retired_sessions WHERE owner_id=?1", [owner])?;
    for (id, project, payload) in records {
        transaction.execute("INSERT INTO retired_sessions(owner_id,session_id,project_id,payload) VALUES (?1,?2,?3,?4)", params![owner,id,project,payload])?;
    }
    transaction.execute("INSERT INTO durable_state_metadata(owner_id,metadata_key,metadata_value,updated_at_ms)
        VALUES (?1,?2,?3,?4) ON CONFLICT(owner_id,metadata_key) DO UPDATE SET metadata_value=excluded.metadata_value,updated_at_ms=excluded.updated_at_ms",
        params![owner,RECEIPT,sequence.to_string(),crate::session::unix_epoch_ms() as i64])?;
    Ok(records.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutover_backfill_reads_room_with_inherited_queued_message_projection() {
        let root = crate::test_support::TestWorktree::new("pre-l12-room-checkpoint");
        let path = root.path().join("state.sqlite");
        let room = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "tree",
            "machine",
            "home",
        );
        let mut stored = serde_json::to_value(&room).unwrap();
        stored["status"] = serde_json::to_value(SessionStatus::Ended).unwrap();
        stored["queued_agent_messages"] = serde_json::json!([{
            "id": "agent-message-1", "agent_id": "agent", "sender": "peer",
            "prompt": "fixture message",
        }]);
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            store
                .save_entity_checkpoint(
                    "home",
                    1,
                    vec![crate::durable_state::DurableCheckpointEntity {
                        kind: "sessions".into(),
                        id: "room".into(),
                        payload_json: stored.to_string(),
                    }],
                )
                .unwrap();
        }

        let store = DurableKernelStateStore::open_owned(path).unwrap();
        let snapshot = store.latest_snapshot_for_owner("home").unwrap().unwrap();
        store
            .backfill_retired_sessions("home", Some(&snapshot))
            .unwrap();
        let stored_room = &snapshot.payload["sessions"][0];
        assert_eq!(stored_room["id"], "room");
        assert!(stored_room.get("queued_agent_messages").is_none());
        let retired = store.retired_session("home", "room").unwrap().unwrap();
        assert_eq!(retired.status(), SessionStatus::Ended);
    }

    /// L11 indexed an ended Room's whole session, with its queued-message projection in the
    /// predecessor shape (`prompt`, no `preview`). Later kernels must still read that row.
    #[test]
    fn backfill_reads_a_predecessor_index_row_without_a_preview() {
        let root = crate::test_support::TestWorktree::new("l11-retired-room-row");
        let path = root.path().join("state.sqlite");
        let store = DurableKernelStateStore::open_owned(path.clone()).unwrap();
        let room = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "tree",
            "machine",
            "home",
        );
        let mut stored = serde_json::to_value(&room).unwrap();
        stored["status"] = serde_json::to_value(SessionStatus::Ended).unwrap();
        stored["queued_agent_messages"] = serde_json::json!([{
            "id": "agent-message-1", "agent_id": "agent", "sender": "peer",
            "prompt": "fixture message",
        }]);
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO retired_sessions(owner_id,session_id,project_id,payload)
                 VALUES ('home','room',?1,?2)",
                params![room.project_id().to_string(), stored.to_string()],
            )
            .unwrap();

        store.backfill_retired_sessions("home", None).unwrap();
        let retired = store.retired_session("home", "room").unwrap().unwrap();
        assert_eq!(retired.status(), SessionStatus::Ended);
    }

    /// Release gate: the backfill accepts a COPY of a previous release's live kernel database.
    /// `CHARIOX_BACKFILL_STATE_COPY=/scratch/kernel.db cargo test -p chariox-kernel --lib
    /// backfill_accepts_a_copy_of_live_state -- --ignored` (it writes to the copy).
    #[test]
    #[ignore = "needs CHARIOX_BACKFILL_STATE_COPY, a copy of a previous release's kernel.db"]
    fn backfill_accepts_a_copy_of_live_state() {
        let path = std::env::var_os("CHARIOX_BACKFILL_STATE_COPY")
            .map(std::path::PathBuf::from)
            .expect("CHARIOX_BACKFILL_STATE_COPY names a copy of a kernel.db");
        let store = DurableKernelStateStore::open_owned(path).unwrap();
        let owner = match std::env::var("CHARIOX_BACKFILL_OWNER") {
            Ok(owner) => owner,
            Err(_) => store
                .lock_connection("test.backfill_owner")
                .unwrap()
                .query_row(
                    "SELECT owner_id FROM durable_state_owner_checkpoint_manifest
                     ORDER BY sequence DESC LIMIT 1",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .unwrap(),
        };
        let snapshot = store.latest_snapshot_for_owner(&owner).unwrap();
        store
            .backfill_retired_sessions(&owner, snapshot.as_ref())
            .unwrap();
        let receipt: String = store
            .lock_connection("test.backfill_receipt")
            .unwrap()
            .query_row(
                "SELECT metadata_value FROM durable_state_metadata
                 WHERE owner_id=?1 AND metadata_key=?2",
                params![owner, RECEIPT],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(receipt, store.latest_event_sequence().unwrap().to_string());
        eprintln!("backfill ok owner={owner} receipt={receipt}");
    }
}
