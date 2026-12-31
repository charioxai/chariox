//! MP-08 / MP-10 / MP-11 A10-S04: a worker run the home ended the turn for stays
//! a stored obligation until the worker stops it, across home restarts.
use super::*;
use serde::Deserialize;

/// The exact worker run the home gave up on without knowing it stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnstoppedWorkerRun {
    pub binding: crate::agent::RemoteAgentBinding,
    pub room_id: String,
    pub agent_id: String,
    pub home_prompt_id: String,
    pub worker_provider_run_id: String,
    /// Failed attempts to tell the worker to stop it.
    pub attempts: u32,
    pub next_attempt_ms: u64,
    /// The worker took the stop and may still be ending the run. It need not be told again; the
    /// agent's next message still waits for that end.
    #[serde(default)]
    pub taken: bool,
}

impl UnstoppedWorkerRun {
    /// A run is reused by later prompts: each prompt that left it working owes its own stop.
    fn key(&self) -> (&str, &str, &str) {
        (
            &self.binding.execution_lease_id,
            &self.worker_provider_run_id,
            &self.home_prompt_id,
        )
    }
}

#[derive(Clone)]
pub enum WorkerStopMutation {
    /// Keeps the attempts of an obligation that is already stored.
    Open(UnstoppedWorkerRun),
    Retry {
        run: UnstoppedWorkerRun,
        next_attempt_ms: u64,
    },
    Take(UnstoppedWorkerRun),
    Discharge(UnstoppedWorkerRun),
    /// Discharges the stop obligation and atomically records the monotonic worker projection
    /// sequence that proved completion, so restart replay restores the acknowledgement even
    /// after a crash between `durable_state_store` and `operational_history_store`.
    DischargeWithProjectionAck {
        run: UnstoppedWorkerRun,
        sequence: u64,
    },
}

pub fn initialize(db: &Connection) -> Result<(), DaemonError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_worker_stop_obligations(lease_id TEXT NOT NULL,run_id TEXT NOT NULL,prompt_id TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(lease_id,run_id,prompt_id));
         CREATE TABLE IF NOT EXISTS agent_worker_stop_projection_acks(delivery_key TEXT PRIMARY KEY,sequence INTEGER NOT NULL);",
    )
    .map_err(sql)
}

pub fn apply(tx: &Transaction<'_>, mutation: WorkerStopMutation) -> Result<Outcome, DaemonError> {
    match mutation {
        WorkerStopMutation::Open(run) => {
            tx.execute(
                "INSERT INTO agent_worker_stop_obligations VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING",
                params![run.key().0, run.key().1, run.key().2, encode(&run)?],
            )
            .map_err(sql)?;
        }
        WorkerStopMutation::Retry {
            mut run,
            next_attempt_ms,
        } => {
            run.attempts += 1;
            run.next_attempt_ms = next_attempt_ms;
            update(tx, &run)?;
        }
        WorkerStopMutation::Take(mut run) => {
            run.taken = true;
            update(tx, &run)?;
        }
        WorkerStopMutation::Discharge(run) => {
            tx.execute(
                "DELETE FROM agent_worker_stop_obligations WHERE lease_id=?1 AND run_id=?2 AND prompt_id=?3",
                params![run.key().0, run.key().1, run.key().2],
            )
            .map_err(sql)?;
        }
        WorkerStopMutation::DischargeWithProjectionAck { run, sequence } => {
            tx.execute(
                "DELETE FROM agent_worker_stop_obligations WHERE lease_id=?1 AND run_id=?2 AND prompt_id=?3",
                params![run.key().0, run.key().1, run.key().2],
            )
            .map_err(sql)?;
            let delivery_key = format!(
                "{}:{}",
                run.binding.worker_kernel_id, run.binding.leased_agent_id
            );
            tx.execute(
                "INSERT INTO agent_worker_stop_projection_acks(delivery_key, sequence)
                 VALUES(?1, ?2)
                 ON CONFLICT(delivery_key) DO UPDATE SET sequence = MAX(sequence, excluded.sequence)",
                params![delivery_key, sequence as i64],
            )
            .map_err(sql)?;
        }
    }
    Ok(Outcome::Saved)
}

/// An obligation discharged meanwhile stays gone.
fn update(tx: &Transaction<'_>, run: &UnstoppedWorkerRun) -> Result<(), DaemonError> {
    tx.execute(
        "UPDATE agent_worker_stop_obligations SET payload=?4 WHERE lease_id=?1 AND run_id=?2 AND prompt_id=?3",
        params![run.key().0, run.key().1, run.key().2, encode(run)?],
    )
    .map_err(sql)?;
    Ok(())
}

impl DurableKernelStateStore {
    pub fn unstopped_worker_runs(&self) -> Result<Vec<UnstoppedWorkerRun>, DaemonError> {
        let db = self.lock_connection("agent.unstopped_worker_runs")?;
        let mut q = db
            .prepare("SELECT payload FROM agent_worker_stop_obligations")
            .map_err(sql)?;
        let rows = q.query_map([], |r| r.get::<_, String>(0)).map_err(sql)?;
        rows.map(|r| decode(&r.map_err(sql)?)).collect()
    }

    pub fn worker_stop_projection_acks(&self) -> Result<Vec<(String, u64)>, DaemonError> {
        let db = self.lock_connection("agent.worker_stop_projection_acks")?;
        let mut q = db
            .prepare("SELECT delivery_key, sequence FROM agent_worker_stop_projection_acks")
            .map_err(sql)?;
        let rows = q
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(sql)?;
        rows.map(|row| {
            let (key, sequence) = row.map_err(sql)?;
            Ok((key, u64::try_from(sequence).unwrap_or(0)))
        })
        .collect()
    }

    pub fn worker_stop_projection_ack(&self, delivery_key: &str) -> Result<u64, DaemonError> {
        let db = self.lock_connection("agent.worker_stop_projection_ack")?;
        let sequence = db
            .query_row(
                "SELECT sequence FROM agent_worker_stop_projection_acks WHERE delivery_key=?1",
                params![delivery_key],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(sql)?
            .unwrap_or(0);
        Ok(u64::try_from(sequence).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    fn run() -> UnstoppedWorkerRun {
        UnstoppedWorkerRun {
            binding: crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker".into(),
                worker_machine_id: "machine".into(),
                execution_lease_id: "lease".into(),
                leased_agent_id: "leased".into(),
                active_worker_provider_run_id: Some("run".into()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: None,
                worker_worktree_id: None,
            },
            room_id: "room".into(),
            agent_id: "agent".into(),
            home_prompt_id: "prompt".into(),
            worker_provider_run_id: "run".into(),
            attempts: 0,
            next_attempt_ms: 0,
            taken: false,
        }
    }

    #[test]
    fn an_open_obligation_keeps_its_attempts_until_it_is_discharged() {
        let f = Fixture::new();
        let apply = |mutation| {
            f.store
                .agent_lifecycle(Operation::WorkerStop(mutation))
                .unwrap()
        };
        apply(WorkerStopMutation::Open(run()));
        apply(WorkerStopMutation::Retry {
            run: run(),
            next_attempt_ms: 90_000,
        });
        apply(WorkerStopMutation::Open(run()));
        let stored = f.store.unstopped_worker_runs().unwrap();
        assert_eq!(
            stored
                .iter()
                .map(|r| (r.attempts, r.next_attempt_ms))
                .collect::<Vec<_>>(),
            [(1, 90_000)],
            "{stored:?}"
        );
        apply(WorkerStopMutation::Take(run()));
        assert!(f.store.unstopped_worker_runs().unwrap()[0].taken);
        apply(WorkerStopMutation::Discharge(run()));
        apply(WorkerStopMutation::Take(run()));
        assert!(f.store.unstopped_worker_runs().unwrap().is_empty());
    }

    #[test]
    fn two_prompts_that_left_one_run_working_each_owe_their_own_stop() {
        let f = Fixture::new();
        let apply = |mutation| {
            f.store
                .agent_lifecycle(Operation::WorkerStop(mutation))
                .unwrap()
        };
        let later = UnstoppedWorkerRun {
            home_prompt_id: "later-prompt".into(),
            ..run()
        };
        apply(WorkerStopMutation::Open(run()));
        apply(WorkerStopMutation::Open(later.clone()));
        assert_eq!(f.store.unstopped_worker_runs().unwrap().len(), 2);
        apply(WorkerStopMutation::Discharge(run()));
        assert_eq!(f.store.unstopped_worker_runs().unwrap(), [later]);
    }

    #[test]
    fn discharging_with_projection_ack_persists_monotonic_sequence() {
        let f = Fixture::new();
        let apply = |mutation| {
            f.store
                .agent_lifecycle(Operation::WorkerStop(mutation))
                .unwrap()
        };
        apply(WorkerStopMutation::Open(run()));
        apply(WorkerStopMutation::DischargeWithProjectionAck {
            run: run(),
            sequence: 12,
        });
        assert!(f.store.unstopped_worker_runs().unwrap().is_empty());
        assert_eq!(
            f.store.worker_stop_projection_acks().unwrap(),
            [("worker:leased".to_string(), 12)]
        );
        // Older sequence never rewinds the stored acknowledgement.
        apply(WorkerStopMutation::DischargeWithProjectionAck {
            run: run(),
            sequence: 5,
        });
        assert_eq!(
            f.store.worker_stop_projection_acks().unwrap(),
            [("worker:leased".to_string(), 12)]
        );
        // Newer sequence advances it monotonically.
        apply(WorkerStopMutation::DischargeWithProjectionAck {
            run: run(),
            sequence: 19,
        });
        assert_eq!(
            f.store.worker_stop_projection_acks().unwrap(),
            [("worker:leased".to_string(), 19)]
        );
        assert_eq!(
            f.store.worker_stop_projection_ack("worker:leased").unwrap(),
            19
        );
        assert_eq!(
            f.store
                .worker_stop_projection_ack("worker:missing")
                .unwrap(),
            0
        );
    }
}
