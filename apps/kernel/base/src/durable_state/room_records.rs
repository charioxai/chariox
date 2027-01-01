// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A Room and its restored or imported agents form one writer request.
//! The individual events and their order on disk stay unchanged.

use super::*;

#[derive(Debug)]
pub struct RoomRecord {
    id: String,
    kind: &'static str,
    subject: String,
    timestamp: u64,
    json: String,
    sequence: AtomicU64,
}

impl RoomRecord {
    pub(crate) fn new(
        kind: &'static str,
        subject: &str,
        payload: &impl Serialize,
    ) -> Result<Self, DaemonError> {
        let timestamp = unix_epoch_ms();
        let json = serde_json::to_string(payload).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.encode_event",
            message: error.to_string(),
        })?;
        Ok(Self {
            id: format!("state_evt_{timestamp}_{}", rand_suffix()),
            kind,
            subject: subject.to_owned(),
            timestamp,
            json,
            sequence: AtomicU64::default(),
        })
    }

    pub(super) fn insert(&self, tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<u64> {
        let sequence = insert_event_in(
            tx,
            &self.id,
            self.kind,
            Some(&self.subject),
            self.timestamp,
            &self.json,
        )?;
        self.sequence.store(sequence, Ordering::Release);
        Ok(sequence)
    }
}

impl DurableKernelStateStore {
    pub(crate) fn append_room_records(&self, records: Vec<RoomRecord>) -> Result<(), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        crate::agent::agent_write_hook::run(&records[0].subject);
        let records: Arc<[RoomRecord]> = records.into();
        self.writer
            .execute(DurableWriteOperation::RoomRecords(records.clone()))?;
        if self.appended_events.receiver_count() > 0 {
            for row in records.iter() {
                let _ = self.appended_events.send(DurableStateEvent {
                    sequence: row.sequence.load(Ordering::Acquire),
                    event_id: row.id.clone(),
                    kind: row.kind.into(),
                    subject_id: Some(row.subject.clone()),
                    timestamp_ms: row.timestamp,
                    payload: serde_json::from_str(&row.json).expect("just encoded the Room record"),
                });
            }
        }
        Ok(())
    }
}
