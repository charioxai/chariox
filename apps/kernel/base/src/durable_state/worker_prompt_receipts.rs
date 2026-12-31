// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::app::LeaseCallerBinding;
use crate::durable_state::ReplayFailure;
use crate::error::DaemonError;

pub(crate) const EVENT_KIND: &str = "remote_lease.prompt_admission_receipt";
const REPAIR_METADATA_OWNER: &str = "worker_prompt_receipts";
const REPAIR_METADATA_KEY: &str = "unreasoned_rejection_repair";
const REPAIR_METADATA_COMPLETE: &str = "complete";
const REPAIR_OPERATION: &str = "durable_state.repair_worker_prompt_receipts";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerPromptReceiptPhase {
    WaitingForMemory,
    Dispatching,
    Accepted,
    Rejected(crate::transport::relay_peer::LeasedPromptRejection),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerPromptReceipt {
    pub home_prompt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_provider_run_id: Option<String>,
    pub execution_lease_id: String,
    pub phase: WorkerPromptReceiptPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerPromptReceiptRecord {
    pub leased_agent_id: String,
    pub receipt: WorkerPromptReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<LeaseCallerBinding>,
    /// Worker-local identity; never projected in the relay receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backing_prompt_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkerPromptReceiptStore {
    durable_state: crate::durable_state::DurableKernelStateStore,
    records: BTreeMap<(String, String), WorkerPromptReceiptRecord>,
    /// Chronological acceptance order of home prompts per leased agent.
    accepted_order: BTreeMap<String, Vec<String>>,
}

fn note_accepted_order(
    accepted_order: &mut BTreeMap<String, Vec<String>>,
    record: &WorkerPromptReceiptRecord,
) {
    if record.receipt.phase != WorkerPromptReceiptPhase::Accepted {
        return;
    }
    let prompts = accepted_order
        .entry(record.leased_agent_id.clone())
        .or_default();
    if !prompts
        .iter()
        .any(|id| id == &record.receipt.home_prompt_id)
    {
        prompts.push(record.receipt.home_prompt_id.clone());
    }
}

impl WorkerPromptReceiptStore {
    pub fn restore(
        durable_state: crate::durable_state::DurableKernelStateStore,
    ) -> Result<Self, DaemonError> {
        Self::restore_checked(durable_state).map_err(|failure| *failure.error)
    }

    pub fn restore_resilient(
        durable_state: crate::durable_state::DurableKernelStateStore,
    ) -> Result<Self, DaemonError> {
        let mut records: BTreeMap<(String, String), WorkerPromptReceiptRecord> = BTreeMap::new();
        let mut accepted_order: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for loaded in durable_state.load_resilient_events_by_kind(EVENT_KIND)? {
            let event = match loaded {
                crate::durable_state::ResilientReplayEvent::Valid(event) => event,
                crate::durable_state::ResilientReplayEvent::CorruptJson { .. } => {
                    durable_state.startup_set_aside().record(
                        "worker_prompt_receipts",
                        EVENT_KIND,
                        None,
                        false,
                        false,
                        false,
                    );
                    continue;
                }
            };
            let Ok(record) = serde_json::from_value::<WorkerPromptReceiptRecord>(event.payload)
            else {
                durable_state.startup_set_aside().record(
                    "worker_prompt_receipts",
                    EVENT_KIND,
                    None,
                    false,
                    false,
                    false,
                );
                continue;
            };
            if event.subject_id.as_deref() != Some(record.leased_agent_id.as_str())
                || !receipt_record_has_identity(&record)
            {
                durable_state.startup_set_aside().record(
                    "worker_prompt_receipts",
                    EVENT_KIND,
                    None,
                    false,
                    false,
                    false,
                );
                continue;
            }
            let key = (
                record.leased_agent_id.clone(),
                record.receipt.home_prompt_id.clone(),
            );
            if let Some(previous) = records.get(&key) {
                if validate_receipt_transition(previous, &record).is_err() {
                    durable_state.startup_set_aside().record(
                        "worker_prompt_receipts",
                        EVENT_KIND,
                        None,
                        false,
                        false,
                        false,
                    );
                    continue;
                }
            }
            note_accepted_order(&mut accepted_order, &record);
            records.insert(key, record);
        }
        Ok(Self {
            durable_state,
            records,
            accepted_order,
        })
    }

    pub fn restore_checked(
        durable_state: crate::durable_state::DurableKernelStateStore,
    ) -> Result<Self, ReplayFailure> {
        let mut records: BTreeMap<(String, String), WorkerPromptReceiptRecord> = BTreeMap::new();
        let mut accepted_order: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for event in durable_state.load_restore_events_by_kind(EVENT_KIND)? {
            let record: WorkerPromptReceiptRecord =
                serde_json::from_value(event.payload).map_err(|error| {
                    ReplayFailure::at_event(
                        event.kind.clone(),
                        event.event_id.clone(),
                        event.sequence,
                        DaemonError::LocalTransport {
                            operation: "restore worker prompt receipt",
                            message: error.to_string(),
                        },
                    )
                })?;
            if event.subject_id.as_deref() != Some(record.leased_agent_id.as_str())
                || !receipt_record_has_identity(&record)
            {
                return Err(ReplayFailure::at_event(
                    event.kind,
                    event.event_id,
                    event.sequence,
                    DaemonError::LocalTransport {
                        operation: "restore worker prompt receipt",
                        message:
                            "durable worker prompt receipt has incomplete or conflicting identity"
                                .to_string(),
                    },
                ));
            }
            let key = (
                record.leased_agent_id.clone(),
                record.receipt.home_prompt_id.clone(),
            );
            if let Some(previous) = records.get(&key) {
                validate_receipt_transition(previous, &record).map_err(|error| {
                    ReplayFailure::at_event(event.kind, event.event_id, event.sequence, error)
                })?;
            }
            note_accepted_order(&mut accepted_order, &record);
            records.insert(key, record);
        }
        Ok(Self {
            durable_state,
            records,
            accepted_order,
        })
    }

    pub fn get(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Option<&WorkerPromptReceiptRecord> {
        self.records
            .get(&(leased_agent_id.to_string(), home_prompt_id.to_string()))
    }

    /// Accepted receipts for `leased_agent_id` in chronological acceptance order.
    pub fn accepted_records_for_leased_agent(
        &self,
        leased_agent_id: &str,
    ) -> Vec<&WorkerPromptReceiptRecord> {
        let Some(order) = self.accepted_order.get(leased_agent_id) else {
            return Vec::new();
        };
        order
            .iter()
            .filter_map(|home_prompt_id| {
                self.records
                    .get(&(leased_agent_id.to_string(), home_prompt_id.clone()))
                    .filter(|record| record.receipt.phase == WorkerPromptReceiptPhase::Accepted)
            })
            .collect()
    }

    /// Most recently accepted home prompt id on `leased_agent_id`.
    pub fn latest_accepted_home_prompt_id(&self, leased_agent_id: &str) -> Option<&str> {
        self.accepted_order
            .get(leased_agent_id)
            .and_then(|order| order.last())
            .map(String::as_str)
    }

    /// The provider run the worker accepted its own prompt `backing_prompt_id` for.
    pub fn accepted_run(&self, leased_agent_id: &str, backing_prompt_id: &str) -> Option<&str> {
        self.records
            .values()
            .find(|record| {
                record.leased_agent_id == leased_agent_id
                    && record.backing_prompt_id.as_deref() == Some(backing_prompt_id)
                    && record.receipt.phase == WorkerPromptReceiptPhase::Accepted
            })
            .and_then(|record| record.receipt.worker_provider_run_id.as_deref())
    }

    /// The execution leases the retained receipts of a leased agent were admitted under.
    pub fn execution_lease_ids_for_leased_agent<'a>(
        &'a self,
        leased_agent_id: &'a str,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.records
            .values()
            .filter(move |record| record.leased_agent_id == leased_agent_id)
            .map(|record| record.receipt.execution_lease_id.as_str())
    }

    pub fn caller_for_leased_agent(&self, leased_agent_id: &str) -> Option<LeaseCallerBinding> {
        let mut caller: Option<LeaseCallerBinding> = None;
        for record in self
            .records
            .values()
            .filter(|record| record.leased_agent_id == leased_agent_id)
        {
            let Some(record_caller) = record.caller.as_ref() else {
                continue;
            };
            if caller
                .as_ref()
                .is_some_and(|current| current != record_caller)
            {
                return None;
            }
            caller = Some(record_caller.clone());
        }
        caller
    }

    pub fn persist(
        &mut self,
        mut record: WorkerPromptReceiptRecord,
    ) -> Result<WorkerPromptReceiptRecord, DaemonError> {
        if !receipt_record_has_identity(&record) {
            return Err(DaemonError::LocalTransport {
                operation: "persist worker prompt receipt",
                message: "worker prompt receipt identity fields are required".to_string(),
            });
        }
        let key = (
            record.leased_agent_id.clone(),
            record.receipt.home_prompt_id.clone(),
        );
        if let Some(previous) = self.records.get(&key) {
            if record.backing_prompt_id.is_none() {
                record.backing_prompt_id = previous.backing_prompt_id.clone();
            }
            validate_receipt_transition(previous, &record)?;
            if record.caller.is_none() {
                record.caller = previous.caller.clone();
            }
            if previous == &record {
                return Ok(record);
            }
        }
        self.durable_state.append_event(
            EVENT_KIND,
            Some(record.leased_agent_id.clone()),
            serde_json::to_value(&record).map_err(|error| DaemonError::LocalTransport {
                operation: "encode worker prompt receipt",
                message: error.to_string(),
            })?,
        )?;
        note_accepted_order(&mut self.accepted_order, &record);
        self.records.insert(key, record.clone());
        Ok(record)
    }
}

/// One-time idempotent repair for worker prompt rejections recorded before Landing 16 as a bare
/// `"rejected"` string without a reason. Rewrites those rows in place to the canonical
/// `{"rejected":"other"}` shape while preserving every lease/caller/run binding field, then records
/// completion in `durable_state_metadata` so subsequent startups skip the repair and replay knows
/// only the current `WorkerPromptReceiptPhase` shape.
pub fn repair_unreasoned_rejections_once(
    connection: &mut Connection,
) -> Result<usize, DaemonError> {
    if repair_already_complete(connection)? {
        return Ok(0);
    }
    let canonical_phase = serde_json::to_value(WorkerPromptReceiptPhase::Rejected(
        crate::transport::relay_peer::LeasedPromptRejection::Other,
    ))
    .map_err(|error| repair_error(error.to_string()))?;

    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| repair_error(error.to_string()))?;
    if repair_already_complete(&transaction)? {
        return Ok(0);
    }

    let rows: Vec<(i64, String)> = {
        let mut select = transaction
            .prepare(
                "SELECT sequence, payload_json
                 FROM durable_state_events
                 WHERE kind = ?1
                   AND CASE
                       WHEN json_valid(payload_json) THEN
                           json_type(payload_json, '$.receipt.phase') = 'text'
                           AND json_extract(payload_json, '$.receipt.phase') = 'rejected'
                       ELSE 0
                   END
                 ORDER BY sequence ASC",
            )
            .map_err(|error| repair_error(error.to_string()))?;
        let rows = select
            .query_map([EVENT_KIND], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|error| repair_error(error.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| repair_error(error.to_string()))?;
        rows
    };

    let mut repaired = Vec::with_capacity(rows.len());
    if !rows.is_empty() {
        let mut update = transaction
            .prepare("UPDATE durable_state_events SET payload_json = ?1 WHERE sequence = ?2")
            .map_err(|error| repair_error(error.to_string()))?;
        for (sequence, payload_json) in rows {
            let mut payload: serde_json::Value = serde_json::from_str(&payload_json)
                .map_err(|error| repair_error(error.to_string()))?;
            let Some(phase) = payload
                .pointer_mut("/receipt/phase")
                .filter(|phase| phase.as_str() == Some("rejected"))
            else {
                continue;
            };
            *phase = canonical_phase.clone();
            let encoded =
                serde_json::to_string(&payload).map_err(|error| repair_error(error.to_string()))?;
            update
                .execute(params![encoded, sequence])
                .map_err(|error| repair_error(error.to_string()))?;
            repaired.push(serde_json::json!({
                "sequence": sequence,
                "leased_agent_id": payload.get("leased_agent_id"),
                "home_prompt_id": payload.pointer("/receipt/home_prompt_id"),
            }));
        }
    }

    transaction
        .execute(
            "INSERT INTO durable_state_metadata (
                 owner_id, metadata_key, metadata_value, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(owner_id, metadata_key) DO UPDATE SET
                 metadata_value = excluded.metadata_value,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                REPAIR_METADATA_OWNER,
                REPAIR_METADATA_KEY,
                REPAIR_METADATA_COMPLETE,
                crate::session::unix_epoch_ms() as i64,
            ],
        )
        .map_err(|error| repair_error(error.to_string()))?;
    transaction
        .commit()
        .map_err(|error| repair_error(error.to_string()))?;

    let repaired_count = repaired.len();
    if repaired_count > 0 {
        const MAX_LOGGED_RECEIPTS: usize = 16;
        crate::logging::info_with_fields(
            "durable_state.repair",
            "repaired worker prompt rejections stored without a reason",
            serde_json::json!({
                "repaired_count": repaired_count,
                "receipts": &repaired[..repaired_count.min(MAX_LOGGED_RECEIPTS)],
            }),
        );
    }
    Ok(repaired_count)
}

fn repair_already_complete(connection: &Connection) -> Result<bool, DaemonError> {
    let status: Option<String> = connection
        .query_row(
            "SELECT metadata_value FROM durable_state_metadata
             WHERE owner_id = ?1 AND metadata_key = ?2",
            params![REPAIR_METADATA_OWNER, REPAIR_METADATA_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| repair_error(error.to_string()))?;
    match status.as_deref() {
        Some(REPAIR_METADATA_COMPLETE) => Ok(true),
        None => Ok(false),
        Some(other) => Err(repair_error(format!(
            "unexpected worker prompt receipt repair marker value {other:?}; inspect durable state before starting"
        ))),
    }
}

fn repair_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: REPAIR_OPERATION,
        message,
    }
}

fn receipt_record_has_identity(record: &WorkerPromptReceiptRecord) -> bool {
    let receipt = &record.receipt;
    !record.leased_agent_id.trim().is_empty()
        && !receipt.home_prompt_id.trim().is_empty()
        && !receipt.execution_lease_id.trim().is_empty()
        && record
            .backing_prompt_id
            .as_deref()
            .is_none_or(|id| !id.trim().is_empty())
        && receipt
            .worker_provider_run_id
            .as_deref()
            .is_none_or(|run_id| !run_id.trim().is_empty())
        && match receipt.phase {
            WorkerPromptReceiptPhase::WaitingForMemory => {
                receipt.worker_provider_run_id.is_none() && record.backing_prompt_id.is_none()
            }
            WorkerPromptReceiptPhase::Accepted => receipt.worker_provider_run_id.is_some(),
            WorkerPromptReceiptPhase::Dispatching | WorkerPromptReceiptPhase::Rejected(_) => true,
        }
}

fn validate_receipt_transition(
    previous: &WorkerPromptReceiptRecord,
    next: &WorkerPromptReceiptRecord,
) -> Result<(), DaemonError> {
    if previous.leased_agent_id != next.leased_agent_id
        || previous.receipt.home_prompt_id != next.receipt.home_prompt_id
        || previous.receipt.execution_lease_id != next.receipt.execution_lease_id
        || previous
            .backing_prompt_id
            .as_ref()
            .zip(next.backing_prompt_id.as_ref())
            .is_some_and(|(old, new)| old != new)
        || previous
            .caller
            .as_ref()
            .zip(next.caller.as_ref())
            .is_some_and(|(old, new)| old != new)
    {
        return Err(receipt_transition_error(
            "worker prompt receipt binding identity or authenticated home changed",
        ));
    }

    if previous == next {
        return Ok(());
    }
    let allowed_phase = match previous.receipt.phase {
        WorkerPromptReceiptPhase::WaitingForMemory => matches!(
            next.receipt.phase,
            WorkerPromptReceiptPhase::Dispatching | WorkerPromptReceiptPhase::Rejected(_)
        ),
        // Only an admission that had no provider run can wait again: nothing of it ran.
        WorkerPromptReceiptPhase::Dispatching => {
            next.receipt.phase != WorkerPromptReceiptPhase::WaitingForMemory
                || (previous.receipt.worker_provider_run_id.is_none()
                    && previous.backing_prompt_id.is_none())
        }
        // Accepted is final but for one case: a stop took the prompt out of the worker's queue
        // before it started, so no completion can follow.
        WorkerPromptReceiptPhase::Accepted => {
            next.receipt.phase
                == WorkerPromptReceiptPhase::Rejected(
                    crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
                )
        }
        WorkerPromptReceiptPhase::Rejected(_) => false,
    };
    let run_identity_is_monotonic = match (
        previous.receipt.worker_provider_run_id.as_deref(),
        next.receipt.worker_provider_run_id.as_deref(),
    ) {
        (Some(previous), Some(next)) => previous == next,
        (Some(_), None) => false,
        (None, _) => true,
    };
    if !allowed_phase || !run_identity_is_monotonic {
        return Err(receipt_transition_error(
            "worker prompt receipt cannot change a settled outcome or provider-run identity",
        ));
    }
    Ok(())
}

fn receipt_transition_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "persist worker prompt receipt",
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(phase: WorkerPromptReceiptPhase) -> WorkerPromptReceiptRecord {
        WorkerPromptReceiptRecord {
            leased_agent_id: "leased-agent-1".to_string(),
            receipt: WorkerPromptReceipt {
                home_prompt_id: "home-prompt-1".to_string(),
                worker_provider_run_id: None,
                execution_lease_id: "lease-1".to_string(),
                phase,
            },
            caller: None,
            backing_prompt_id: None,
        }
    }

    #[test]
    fn worker_prompt_receipt_cannot_switch_its_backing_turn_while_dispatching() {
        let mut before = receipt(WorkerPromptReceiptPhase::Dispatching);
        before.backing_prompt_id = Some("backing-1".into());
        let mut after = before.clone();
        after.backing_prompt_id = Some("backing-2".into());
        assert!(validate_receipt_transition(&before, &after).is_err());
    }

    #[test]
    fn worker_prompt_receipts_survive_restart_and_fence_settled_admission() {
        let root = std::env::temp_dir().join(format!(
            "chariox-worker-prompt-receipts-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms(),
        ));
        let path = root.join("state.db");
        let durable = crate::durable_state::DurableKernelStateStore::open(path.clone())
            .expect("durable state should open");
        let mut store = WorkerPromptReceiptStore::restore(durable.clone())
            .expect("empty receipt state should restore");
        let waiting = receipt(WorkerPromptReceiptPhase::WaitingForMemory);
        store
            .persist(waiting.clone())
            .expect("memory wait should persist before worker admission");
        drop(store);
        drop(durable);

        let durable = crate::durable_state::DurableKernelStateStore::open(path.clone())
            .expect("durable state should reopen while waiting");
        let mut store = WorkerPromptReceiptStore::restore(durable.clone())
            .expect("memory wait should restore without a worker run");
        assert_eq!(store.get("leased-agent-1", "home-prompt-1"), Some(&waiting));
        store
            .persist(receipt(WorkerPromptReceiptPhase::Dispatching))
            .expect("dispatching receipt should persist");
        store
            .persist(waiting.clone())
            .expect("an admission without a run can wait again");
        let mut bound = receipt(WorkerPromptReceiptPhase::Dispatching);
        bound.receipt.worker_provider_run_id = Some("worker-run-1".to_string());
        store
            .persist(bound)
            .expect("the run of the next admission should persist");
        assert!(store.persist(waiting).is_err());
        let mut accepted = receipt(WorkerPromptReceiptPhase::Accepted);
        accepted.receipt.worker_provider_run_id = Some("worker-run-1".to_string());
        accepted.backing_prompt_id = Some("worker-prompt-1".into());
        store
            .persist(accepted.clone())
            .expect("acceptance should persist");
        assert!(store
            .persist(receipt(WorkerPromptReceiptPhase::Rejected(
                crate::transport::relay_peer::LeasedPromptRejection::ExecutableMissing,
            )))
            .is_err());
        let mut changed_lease = accepted.clone();
        changed_lease.receipt.execution_lease_id = "lease-2".to_string();
        assert!(store.persist(changed_lease).is_err());
        drop(store);
        drop(durable);

        let reopened = crate::durable_state::DurableKernelStateStore::open(path)
            .expect("durable state should reopen");
        let mut restored = WorkerPromptReceiptStore::restore(reopened.clone())
            .expect("accepted receipt should restore");
        assert_eq!(
            restored.get("leased-agent-1", "home-prompt-1"),
            Some(&accepted)
        );
        assert!(restored
            .persist(receipt(WorkerPromptReceiptPhase::Dispatching))
            .is_err());
        let mut withdrawn = accepted.clone();
        withdrawn.receipt.phase = WorkerPromptReceiptPhase::Rejected(
            crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
        );
        let mut on_another_run = withdrawn.clone();
        on_another_run.receipt.worker_provider_run_id = Some("worker-run-2".to_string());
        assert!(restored.persist(on_another_run).is_err());
        restored
            .persist(withdrawn.clone())
            .expect("an accepted prompt stopped before it started should end");
        assert!(restored.persist(accepted).is_err());
        drop(restored);
        let restored = WorkerPromptReceiptStore::restore(reopened.clone())
            .expect("a withdrawn prompt should restore");
        assert_eq!(
            restored.get("leased-agent-1", "home-prompt-1"),
            Some(&withdrawn)
        );
        drop(restored);
        drop(reopened);
        let _ = std::fs::remove_dir_all(root);
    }

    /// A worker that rejected a leased prompt before Landing 16 stored the rejection as a bare
    /// `"rejected"`, without its reason. Opening that pre-repair database rewrites the row on disk
    /// once to `{"rejected":"other"}`, records the repair marker, and preserves the settled fence.
    #[test]
    fn one_time_repair_rewrites_unreasoned_rejections_on_disk_and_marks_done() {
        let directory = crate::test_support::TestTempDir::new("worker-prompt-receipts-repair");
        let path = directory.path().join("state.db");
        let caller = LeaseCallerBinding {
            home_kernel_id: "home-kernel-1".to_string(),
            authenticated_machine_id: "machine-1".to_string(),
            owner_user_id: "user-1".to_string(),
            realm_id: "realm-1".to_string(),
            public_key_thumbprint: "thumbprint-1".to_string(),
        };
        let dispatching_payload = serde_json::json!({
            "leased_agent_id": "leased-agent-1",
            "receipt": {
                "home_prompt_id": "home-prompt-1",
                "worker_provider_run_id": "worker-run-1",
                "execution_lease_id": "lease-1",
                "phase": "dispatching",
            },
            "caller": &caller,
            "backing_prompt_id": "backing-1",
        });
        let unreasoned_rejected_payload = serde_json::json!({
            "leased_agent_id": "leased-agent-1",
            "receipt": {
                "home_prompt_id": "home-prompt-1",
                "worker_provider_run_id": "worker-run-1",
                "execution_lease_id": "lease-1",
                "phase": "rejected",
            },
            "caller": &caller,
            "backing_prompt_id": "backing-1",
        });
        let accepted_payload = serde_json::json!({
            "leased_agent_id": "leased-agent-1",
            "receipt": {
                "home_prompt_id": "home-prompt-2",
                "worker_provider_run_id": "worker-run-2",
                "execution_lease_id": "lease-2",
                "phase": "accepted",
            },
            "backing_prompt_id": "backing-2",
        });
        let reasoned_rejected_payload = serde_json::json!({
            "leased_agent_id": "leased-agent-1",
            "receipt": {
                "home_prompt_id": "home-prompt-3",
                "execution_lease_id": "lease-3",
                "phase": { "rejected": "executable_missing" },
            },
        });

        // Seed a pre-repair L15-style SQLite store with no repair marker in durable_state_metadata.
        {
            let conn = rusqlite::Connection::open(&path).expect("seed db should open");
            conn.execute_batch(
                "CREATE TABLE durable_state_events (
                    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                    event_id TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    subject_id TEXT,
                    timestamp_ms INTEGER NOT NULL,
                    payload_json TEXT NOT NULL
                );",
            )
            .expect("seed events table should create");
            for (event_id, payload) in [
                ("evt-dispatch", &dispatching_payload),
                ("evt-l15-rejected", &unreasoned_rejected_payload),
                ("evt-accepted", &accepted_payload),
                ("evt-reasoned-rejected", &reasoned_rejected_payload),
            ] {
                conn.execute(
                    "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![
                        event_id,
                        EVENT_KIND,
                        "leased-agent-1",
                        1_700_000_000_000_i64,
                        payload.to_string(),
                    ],
                )
                .expect("seed event should insert");
            }
        }

        // First open runs the one-time repair in place and marks it complete.
        let durable = crate::durable_state::DurableKernelStateStore::open(path.clone())
            .expect("pre-repair durable state should open");

        {
            let conn = rusqlite::Connection::open(&path).expect("repaired db should open");
            let stored_rejected_json: String = conn
                .query_row(
                    "SELECT payload_json FROM durable_state_events WHERE event_id = 'evt-l15-rejected'",
                    [],
                    |row| row.get(0),
                )
                .expect("repaired row should exist");
            let stored_rejected: serde_json::Value =
                serde_json::from_str(&stored_rejected_json).expect("repaired row should be json");
            assert_eq!(
                stored_rejected.pointer("/receipt/phase"),
                Some(&serde_json::json!({ "rejected": "other" })),
                "bare rejected receipt must be rewritten on disk to canonical shape"
            );
            assert_eq!(stored_rejected["leased_agent_id"], "leased-agent-1");
            assert_eq!(
                stored_rejected["receipt"]["home_prompt_id"],
                "home-prompt-1"
            );
            assert_eq!(stored_rejected["receipt"]["execution_lease_id"], "lease-1");
            assert_eq!(
                stored_rejected["receipt"]["worker_provider_run_id"],
                "worker-run-1"
            );
            assert_eq!(stored_rejected["backing_prompt_id"], "backing-1");
            assert_eq!(
                stored_rejected["caller"],
                serde_json::to_value(&caller).expect("caller serializes")
            );

            let bare_remaining: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM durable_state_events
                     WHERE kind = ?1
                       AND json_type(payload_json, '$.receipt.phase') = 'text'
                       AND json_extract(payload_json, '$.receipt.phase') = 'rejected'",
                    [EVENT_KIND],
                    |row| row.get(0),
                )
                .expect("count query should succeed");
            assert_eq!(bare_remaining, 0, "no bare rejected receipts may remain");

            let stored_accepted_json: String = conn
                .query_row(
                    "SELECT payload_json FROM durable_state_events WHERE event_id = 'evt-accepted'",
                    [],
                    |row| row.get(0),
                )
                .expect("accepted row should remain");
            assert_eq!(stored_accepted_json, accepted_payload.to_string());

            let stored_reasoned_json: String = conn
                .query_row(
                    "SELECT payload_json FROM durable_state_events WHERE event_id = 'evt-reasoned-rejected'",
                    [],
                    |row| row.get(0),
                )
                .expect("reasoned rejection row should remain");
            assert_eq!(stored_reasoned_json, reasoned_rejected_payload.to_string());

            let marker: Option<String> = conn
                .query_row(
                    "SELECT metadata_value FROM durable_state_metadata
                     WHERE owner_id = 'worker_prompt_receipts'
                       AND metadata_key = 'unreasoned_rejection_repair'",
                    [],
                    |row| row.get(0),
                )
                .ok();
            assert_eq!(
                marker.as_deref(),
                Some("complete"),
                "one-time repair completion marker must be recorded"
            );
        }

        let mut store = WorkerPromptReceiptStore::restore(durable.clone())
            .expect("repaired receipt store should restore");
        let expected_rejected = WorkerPromptReceiptRecord {
            leased_agent_id: "leased-agent-1".to_string(),
            receipt: WorkerPromptReceipt {
                home_prompt_id: "home-prompt-1".to_string(),
                worker_provider_run_id: Some("worker-run-1".to_string()),
                execution_lease_id: "lease-1".to_string(),
                phase: WorkerPromptReceiptPhase::Rejected(
                    crate::transport::relay_peer::LeasedPromptRejection::Other,
                ),
            },
            caller: Some(caller.clone()),
            backing_prompt_id: Some("backing-1".to_string()),
        };
        assert_eq!(
            store.get("leased-agent-1", "home-prompt-1"),
            Some(&expected_rejected)
        );
        assert!(store
            .persist(receipt(WorkerPromptReceiptPhase::Dispatching))
            .is_err());
        drop(store);
        drop(durable);

        // Second open is a no-op and restores the exact canonical receipt.
        let reopened = crate::durable_state::DurableKernelStateStore::open(path)
            .expect("repaired durable state should reopen");
        let restored = WorkerPromptReceiptStore::restore(reopened)
            .expect("second boot should restore canonical receipt");
        assert_eq!(
            restored.get("leased-agent-1", "home-prompt-1"),
            Some(&expected_rejected)
        );
    }

    /// Once the one-time repair has already completed, reopening skips the repair and normal
    /// startup replay knows only the canonical `WorkerPromptReceiptPhase` shape.
    #[test]
    fn startup_replay_rejects_unreasoned_rejection_once_repair_has_run() {
        let directory =
            crate::test_support::TestTempDir::new("worker-prompt-receipts-no-legacy-replay");
        let path = directory.path().join("state.db");
        let durable = crate::durable_state::DurableKernelStateStore::open(path.clone())
            .expect("fresh durable state should open");
        durable
            .append_event(
                EVENT_KIND,
                Some("leased-agent-1".to_string()),
                serde_json::json!({
                    "leased_agent_id": "leased-agent-1",
                    "receipt": {
                        "home_prompt_id": "home-prompt-1",
                        "execution_lease_id": "lease-1",
                        "phase": "rejected",
                    },
                }),
            )
            .expect("fixture event should append");
        drop(durable);

        // Reopening must skip the already-completed one-time repair rather than rewriting on every boot.
        let reopened = crate::durable_state::DurableKernelStateStore::open(path.clone())
            .expect("reopening should succeed without re-running completed repair");
        {
            let conn = rusqlite::Connection::open(&path).expect("db should open");
            let phase: String = conn
                .query_row(
                    "SELECT json_extract(payload_json, '$.receipt.phase')
                     FROM durable_state_events WHERE kind = ?1",
                    [EVENT_KIND],
                    |row| row.get(0),
                )
                .expect("row should remain");
            assert_eq!(
                phase, "rejected",
                "second open must skip the one-time repair once marked complete"
            );
        }
        assert!(
            WorkerPromptReceiptStore::restore(reopened).is_err(),
            "startup replay must fail clearly on bare rejected phase instead of silently reinterpreting it"
        );
    }

    /// A corrupt or unexpected receipt phase is never silently rewritten even on a pre-repair store,
    /// and startup replay fails clearly.
    #[test]
    fn corrupt_phase_is_not_rewritten_and_fails_replay() {
        let directory = crate::test_support::TestTempDir::new("worker-prompt-receipts-corrupt");
        let path = directory.path().join("state.db");
        {
            let conn = rusqlite::Connection::open(&path).expect("seed db should open");
            conn.execute_batch(
                "CREATE TABLE durable_state_events (
                    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                    event_id TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    subject_id TEXT,
                    timestamp_ms INTEGER NOT NULL,
                    payload_json TEXT NOT NULL
                );",
            )
            .expect("seed events table should create");
            conn.execute(
                "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
                 VALUES ('evt-corrupt', ?1, 'leased-agent-1', 1700000000000, ?2)",
                rusqlite::params![
                    EVENT_KIND,
                    serde_json::json!({
                        "leased_agent_id": "leased-agent-1",
                        "receipt": {
                            "home_prompt_id": "home-prompt-1",
                            "execution_lease_id": "lease-1",
                            "phase": "not_a_real_phase",
                        },
                    })
                    .to_string(),
                ],
            )
            .expect("corrupt row should insert");
        }

        let durable = crate::durable_state::DurableKernelStateStore::open(path)
            .expect("open should succeed and leave corrupt phase untouched");
        assert!(
            WorkerPromptReceiptStore::restore(durable).is_err(),
            "corrupt phase must fail startup replay clearly"
        );
    }

    /// A receipt row whose JSON does not parse fails the state check with its record kind,
    /// event ID and sequence, like every other receipt replay failure.
    #[test]
    fn undecodable_receipt_names_its_record() {
        let directory = crate::test_support::TestTempDir::new("worker-prompt-receipts-undecodable");
        let path = directory.path().join("state.db");
        let durable = crate::durable_state::DurableKernelStateStore::open(path.clone())
            .expect("fresh durable state should open");
        durable
            .append_event(
                EVENT_KIND,
                Some("leased-agent-1".to_string()),
                serde_json::json!({ "leased_agent_id": "leased-agent-1" }),
            )
            .expect("fixture event should append");
        drop(durable);
        let (event_id, sequence): (String, i64) = {
            let conn = rusqlite::Connection::open(&path).expect("db should open");
            conn.execute(
                "UPDATE durable_state_events SET payload_json = '{not json' WHERE kind = ?1",
                [EVENT_KIND],
            )
            .expect("payload should be corrupted");
            conn.query_row(
                "SELECT event_id, sequence FROM durable_state_events WHERE kind = ?1",
                [EVENT_KIND],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("row should remain")
        };

        let durable = crate::durable_state::DurableKernelStateStore::open(path)
            .expect("open should leave the undecodable row to replay");
        let failure = WorkerPromptReceiptStore::restore_checked(durable)
            .expect_err("an undecodable receipt must fail replay");
        let message = failure.to_string();
        assert!(
            message.contains(&format!("record kind {EVENT_KIND:?}"))
                && message.contains(&format!("id {event_id:?}"))
                && message.contains(&format!("sequence {sequence}")),
            "failure must name the receipt record: {message}"
        );
    }

    #[test]
    fn unexpected_repair_marker_fails_open_clearly() {
        let directory = crate::test_support::TestTempDir::new("worker-prompt-receipts-bad-marker");
        let path = directory.path().join("state.db");
        let durable = crate::durable_state::DurableKernelStateStore::open(path.clone())
            .expect("initial open should succeed");
        drop(durable);
        {
            let conn = rusqlite::Connection::open(&path).expect("db should open");
            conn.execute(
                "UPDATE durable_state_metadata SET metadata_value = 'partial'
                 WHERE owner_id = ?1 AND metadata_key = ?2",
                params![REPAIR_METADATA_OWNER, REPAIR_METADATA_KEY],
            )
            .expect("marker update should succeed");
        }
        assert!(
            crate::durable_state::DurableKernelStateStore::open(path).is_err(),
            "unexpected repair marker value must fail open clearly"
        );
    }
}
