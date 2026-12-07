use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::app::LeaseCallerBinding;
use crate::error::DaemonError;

const EVENT_KIND: &str = "remote_lease.prompt_admission_receipt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkerPromptReceiptPhase {
    WaitingForMemory,
    Dispatching,
    Accepted,
    Rejected(crate::transport::relay_peer::LeasedPromptRejection),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorkerPromptReceipt {
    pub(crate) home_prompt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) worker_provider_run_id: Option<String>,
    pub(crate) execution_lease_id: String,
    pub(crate) phase: WorkerPromptReceiptPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorkerPromptReceiptRecord {
    pub(crate) leased_agent_id: String,
    pub(crate) receipt: WorkerPromptReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) caller: Option<LeaseCallerBinding>,
    /// Worker-local identity; never projected in the relay receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) backing_prompt_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct WorkerPromptReceiptStore {
    durable_state: crate::durable_state::DurableKernelStateStore,
    records: BTreeMap<(String, String), WorkerPromptReceiptRecord>,
}

impl WorkerPromptReceiptStore {
    pub(crate) fn restore(
        durable_state: crate::durable_state::DurableKernelStateStore,
    ) -> Result<Self, DaemonError> {
        let mut records: BTreeMap<(String, String), WorkerPromptReceiptRecord> = BTreeMap::new();
        for event in durable_state.load_events_by_kind(EVENT_KIND)? {
            let record: WorkerPromptReceiptRecord = serde_json::from_value(
                with_unrecorded_rejection_reason(event.payload),
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "restore worker prompt receipt",
                message: error.to_string(),
            })?;
            if event.subject_id.as_deref() != Some(record.leased_agent_id.as_str())
                || !receipt_record_has_identity(&record)
            {
                return Err(DaemonError::LocalTransport {
                    operation: "restore worker prompt receipt",
                    message: "durable worker prompt receipt has incomplete or conflicting identity"
                        .to_string(),
                });
            }
            let key = (
                record.leased_agent_id.clone(),
                record.receipt.home_prompt_id.clone(),
            );
            if let Some(previous) = records.get(&key) {
                validate_receipt_transition(previous, &record)?;
            }
            records.insert(key, record);
        }
        Ok(Self {
            durable_state,
            records,
        })
    }

    pub(crate) fn get(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Option<&WorkerPromptReceiptRecord> {
        self.records
            .get(&(leased_agent_id.to_string(), home_prompt_id.to_string()))
    }

    /// The execution leases the retained receipts of a leased agent were admitted under.
    pub(crate) fn execution_lease_ids_for_leased_agent<'a>(
        &'a self,
        leased_agent_id: &'a str,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.records
            .values()
            .filter(move |record| record.leased_agent_id == leased_agent_id)
            .map(|record| record.receipt.execution_lease_id.as_str())
    }

    pub(crate) fn caller_for_leased_agent(
        &self,
        leased_agent_id: &str,
    ) -> Option<LeaseCallerBinding> {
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

    pub(crate) fn persist(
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
        self.records.insert(key, record.clone());
        Ok(record)
    }
}

/// A worker that rejected a leased prompt before Landing 16 stored the rejection as a bare
/// `"rejected"`, without its reason. It reads back as a rejection whose reason was not recorded
/// (`Other`), so the kernel starts and the receipt still fences a late admission of that prompt.
fn with_unrecorded_rejection_reason(mut payload: serde_json::Value) -> serde_json::Value {
    if let Some(phase) = payload
        .pointer_mut("/receipt/phase")
        .filter(|phase| phase.as_str() == Some("rejected"))
    {
        *phase = serde_json::json!({ "rejected": "other" });
        crate::logging::warn_with_fields(
            "durable_state.recovery",
            "a worker prompt rejection stored without its reason reads as a rejection whose reason was not recorded",
            serde_json::json!({
                "leased_agent_id": payload.get("leased_agent_id"),
                "home_prompt_id": payload.pointer("/receipt/home_prompt_id"),
            }),
        );
    }
    payload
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
        WorkerPromptReceiptPhase::Dispatching => {
            next.receipt.phase != WorkerPromptReceiptPhase::WaitingForMemory
        }
        WorkerPromptReceiptPhase::Accepted | WorkerPromptReceiptPhase::Rejected(_) => false,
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
        drop(restored);
        drop(reopened);
        let _ = std::fs::remove_dir_all(root);
    }

    /// A worker that rejected a leased prompt before Landing 16 stored the rejection as a bare
    /// `"rejected"`, without its reason. Such a store restores (the kernel starts), and the receipt
    /// reads back as a rejection whose reason was not recorded, still fencing a late admission.
    #[test]
    fn a_rejection_stored_without_its_reason_restores() {
        let directory = crate::test_support::TestTempDir::new("worker-prompt-receipts-unreasoned");
        let durable =
            crate::durable_state::DurableKernelStateStore::open(directory.path().join("state.db"))
                .expect("durable state should open");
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
            .expect("the stored receipt should append");
        let mut store = WorkerPromptReceiptStore::restore(durable)
            .expect("a rejection stored without its reason should restore");
        assert_eq!(
            store.get("leased-agent-1", "home-prompt-1"),
            Some(&receipt(WorkerPromptReceiptPhase::Rejected(
                crate::transport::relay_peer::LeasedPromptRejection::Other,
            )))
        );
        assert!(store
            .persist(receipt(WorkerPromptReceiptPhase::Dispatching))
            .is_err());
    }
}
