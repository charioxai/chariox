use chariox_kernel_base::boundary_stores::quiescence_error;
#[cfg(any(test, feature = "test-support"))]
use chariox_kernel_base::boundary_stores::QUIESCENCE_EVENT_KIND;
pub use chariox_kernel_base::boundary_stores::{
    ManagedKernelAdmissionGuard, ManagedKernelQuiescenceChallenge, ManagedKernelQuiescenceGate,
    ManagedKernelQuiescenceOutcome,
};

#[cfg(any(test, feature = "test-support"))]
use std::sync::{Arc, Mutex};

#[cfg(any(test, feature = "test-support"))]
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;

use super::managed_activity_persistence::ManagedActivityObservation;
#[cfg(any(test, feature = "test-support"))]
use super::managed_activity_persistence::ManagedActivityTransitionState;

impl super::KernelRuntimeState {
    /// Whether this kernel runs on a managed machine, by its confirmed registration at start.
    pub fn runs_on_managed_machine(&self) -> bool {
        self.owned.managed_kernel_quiescence.is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_managed_machine_for_test(&mut self) {
        self.owned.managed_kernel_quiescence = Some(
            ManagedKernelQuiescenceGate::restore(
                self.owned.durable_state_store.clone(),
                "managed-machine-test".into(),
                self.owned.managed_activity_mutation_lock.clone(),
            )
            .unwrap(),
        );
    }

    pub fn spawn_managed_kernel_quiescence(
        &self,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Option<tokio::task::JoinHandle<Result<(), DaemonError>>> {
        self.owned
            .managed_kernel_quiescence_client
            .clone()
            .map(|client| tokio::spawn(client.run(self.clone(), shutdown)))
    }

    pub fn confirm_managed_activity_report(
        &self,
        cloud_sequence: u32,
        local_transition_sequence: u64,
        observation: ManagedActivityObservation,
    ) {
        if let Some(gate) = &self.owned.managed_kernel_quiescence {
            gate.confirm_activity_report(cloud_sequence, local_transition_sequence, observation);
        }
    }

    pub fn reserve_managed_kernel_for_stop(
        &self,
        challenge: ManagedKernelQuiescenceChallenge,
    ) -> Result<bool, DaemonError> {
        let Some(gate) = &self.owned.managed_kernel_quiescence else {
            return Ok(false);
        };
        self.owned.room_execs.report_work();
        self.owned.room_terminals.report_work();
        gate.reserve_if_current(challenge, || {
            self.owned.current_managed_activity_observation_unlocked()
        })
    }

    pub fn apply_managed_kernel_stop_release(
        &self,
        challenge: &ManagedKernelQuiescenceChallenge,
        outcome: ManagedKernelQuiescenceOutcome,
        result_sequence: u64,
    ) -> Result<(), DaemonError> {
        let gate = self
            .owned
            .managed_kernel_quiescence
            .as_ref()
            .ok_or_else(|| quiescence_error("managed kernel quiescence is not configured"))?;
        self.owned.room_execs.report_work();
        self.owned.room_terminals.report_work();
        gate.apply_release(challenge, outcome, result_sequence, || {
            self.owned.current_managed_activity_observation_unlocked()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_STATE: AtomicU64 = AtomicU64::new(1);

    fn fixture(
        label: &str,
    ) -> (
        std::path::PathBuf,
        DurableKernelStateStore,
        ManagedActivityTransitionState,
        Arc<ManagedKernelQuiescenceGate>,
        Arc<Mutex<()>>,
    ) {
        let path = std::env::temp_dir().join(format!(
            "chariox-quiescence-{label}-{}-{}.sqlite",
            std::process::id(),
            NEXT_STATE.fetch_add(1, Ordering::Relaxed),
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("open durable store");
        let transitions =
            ManagedActivityTransitionState::new(store.clone(), Some("kernel-1".into()));
        transitions
            .record_current_transition(|| {
                (
                    0,
                    crate::runtime::state::ManagedActivityCounts::in_flight(0),
                    1_000,
                )
            })
            .expect("persist initial idle observation");
        let mutation_lock = Arc::new(Mutex::new(()));
        let gate = ManagedKernelQuiescenceGate::restore(
            store.clone(),
            "kernel-1".into(),
            Arc::clone(&mutation_lock),
        )
        .expect("restore empty admission fence");
        (path, store, transitions, gate, mutation_lock)
    }

    fn challenge(challenge_id: &str, nonce: &str) -> ManagedKernelQuiescenceChallenge {
        ManagedKernelQuiescenceChallenge {
            challenge_id: challenge_id.into(),
            account_id: "account-1".into(),
            environment_id: "environment-1".into(),
            machine_id: "machine-1".into(),
            kernel_id: "kernel-1".into(),
            desired_revision: 4,
            idle_sequence: 7,
            idle_deadline_at: "2026-09-26T00:00:00.000Z".into(),
            stop_operation_id: "stop-1".into(),
            nonce: nonce.into(),
        }
    }

    fn current_idle(
        transitions: &ManagedActivityTransitionState,
    ) -> Result<(u64, ManagedActivityObservation), DaemonError> {
        transitions.current_observation_with_sequence(0)
    }

    fn cleanup(path: &std::path::Path, store: DurableKernelStateStore) {
        drop(store);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
        let _ = std::fs::remove_file(path.with_extension("managed-activity.pending.json"));
    }

    #[tokio::test]
    async fn room_exec_is_work_until_reaped_and_respects_the_stop_fence() {
        let (path, store, transitions, gate, _) = fixture("exec-fence");
        let service = crate::room_exec::RoomExecService::default();
        let changes = Arc::new(AtomicU64::new(0));
        let observed = changes.clone();
        let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            observed.fetch_add(1, Ordering::SeqCst);
        });
        service.link_managed_kernel(gate.clone(), Arc::downgrade(&callback));
        let command = vec!["/bin/sleep".into(), "60".into()];
        let id = service
            .open("room", std::path::Path::new("/"), &command)
            .unwrap();
        assert!(service.has_running_work());
        service.close("room", &id).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while service.has_running_work() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            changes.load(Ordering::SeqCst) >= 2,
            "busy and idle transitions both reach the managed reporter"
        );
        gate.confirm_activity_report(
            7,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        assert!(gate
            .reserve_if_current(challenge("exec-stop", "nonce"), || current_idle(
                &transitions
            ))
            .unwrap());
        assert!(
            service
                .open("room", std::path::Path::new("/"), &command)
                .is_err(),
            "a reserved managed stop fences exec just like terminal open"
        );
        cleanup(&path, store);
    }

    #[test]
    fn reservation_requires_report_confirmed_current_idle_transition() {
        let (path, store, transitions, gate, _) = fixture("current-idle");
        gate.confirm_activity_report(
            7,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        transitions
            .record_current_transition(|| {
                (
                    1,
                    crate::runtime::state::ManagedActivityCounts::in_flight(1),
                    2_000,
                )
            })
            .expect("persist busy transition");
        transitions
            .record_current_transition(|| {
                (
                    2,
                    crate::runtime::state::ManagedActivityCounts::in_flight(0),
                    3_000,
                )
            })
            .expect("persist new idle transition");

        assert!(!gate
            .reserve_if_current(challenge("challenge-1", "nonce-1"), || {
                current_idle(&transitions)
            })
            .expect("stale accepted sequence must return busy"));
        assert!(
            gate.admission_guard().is_ok(),
            "busy must not install a fence"
        );
        cleanup(&path, store);
    }

    #[test]
    fn restart_requires_activity_confirmation_before_first_reservation() {
        let (path, store, transitions, gate, _) = fixture("restart-unconfirmed");
        assert!(!gate
            .reserve_if_current(challenge("challenge-1", "nonce-1"), || {
                current_idle(&transitions)
            })
            .expect("unconfirmed reporter state must return busy"));
        assert!(gate.admission_guard().is_ok());
        cleanup(&path, store);
    }

    #[test]
    fn stopped_retains_fence_and_exact_newer_keep_running_releases_it() {
        let (path, store, transitions, gate, mutation_lock) = fixture("release-sequence");
        let challenge = challenge("challenge-1", "nonce-1");
        gate.confirm_activity_report(
            challenge.idle_sequence,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        assert!(gate
            .reserve_if_current(challenge.clone(), || current_idle(&transitions))
            .expect("current accepted idle can be fenced"));
        let mut admission_ran = false;
        assert!(gate
            .with_open_admission(|| {
                admission_ran = true;
                Ok(())
            })
            .is_err());
        assert!(
            !admission_ran,
            "provider or queue action must not cross a fence"
        );

        let current = || current_idle(&transitions);
        gate.apply_release(
            &challenge,
            ManagedKernelQuiescenceOutcome::Stopped,
            1,
            current,
        )
        .expect("terminal stop receipt should persist");
        assert!(
            gate.admission_guard().is_err(),
            "stopped keeps admission closed"
        );
        drop(gate);
        let gate =
            ManagedKernelQuiescenceGate::restore(store.clone(), "kernel-1".into(), mutation_lock)
                .expect("restore stopped receipt and retained fence");
        assert!(
            gate.admission_guard().is_err(),
            "restart cannot clear a stopped fence"
        );
        gate.apply_release(
            &challenge,
            ManagedKernelQuiescenceOutcome::Stopped,
            1,
            || current_idle(&transitions),
        )
        .expect("exact stopped ACK replay is idempotent");
        assert!(
            gate.apply_release(
                &challenge,
                ManagedKernelQuiescenceOutcome::KeepRunning,
                1,
                || current_idle(&transitions),
            )
            .is_err(),
            "a conflicting sequence cannot replace the stopped decision"
        );
        gate.apply_release(
            &challenge,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            2,
            || current_idle(&transitions),
        )
        .expect("newer exact keep-running release should persist");
        gate.apply_release(
            &challenge,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            2,
            || current_idle(&transitions),
        )
        .expect("exact keep-running ACK replay is idempotent");
        assert!(gate.admission_guard().is_ok());
        assert!(
            gate.apply_release(
                &challenge,
                ManagedKernelQuiescenceOutcome::KeepRunning,
                3,
                || current_idle(&transitions),
            )
            .is_err(),
            "a keep-running receipt cannot be advanced later"
        );
        cleanup(&path, store);
    }

    #[test]
    fn reserved_keep_running_sequence_one_cancels_unclaimed_stop_and_survives_restart() {
        let (path, store, transitions, gate, mutation_lock) = fixture("reserved-cancel");
        let challenge = challenge("challenge-canceled", "nonce-canceled");
        gate.confirm_activity_report(
            challenge.idle_sequence,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        assert!(gate
            .reserve_if_current(challenge.clone(), || current_idle(&transitions))
            .expect("current accepted idle can be fenced"));
        assert!(
            gate.admission_guard().is_err(),
            "reservation closes admission"
        );

        gate.apply_release(
            &challenge,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            1,
            || current_idle(&transitions),
        )
        .expect("Cloud may cancel a reserved but unclaimed stop with sequence one");
        assert!(
            gate.admission_guard().is_ok(),
            "exact cancellation releases its fence"
        );
        gate.apply_release(
            &challenge,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            1,
            || current_idle(&transitions),
        )
        .expect("lost release ACK can be retried idempotently");
        assert!(!gate
            .reserve_if_current(challenge.clone(), || current_idle(&transitions))
            .expect("delayed reserve for canceled challenge stays busy"));

        drop(gate);
        let restored =
            ManagedKernelQuiescenceGate::restore(store.clone(), "kernel-1".into(), mutation_lock)
                .expect("restore durable cancellation receipt");
        assert!(
            restored.admission_guard().is_ok(),
            "restart keeps matching fence released"
        );
        restored
            .apply_release(
                &challenge,
                ManagedKernelQuiescenceOutcome::KeepRunning,
                1,
                || current_idle(&transitions),
            )
            .expect("exact release replay remains ACKable after restart");
        assert!(
            restored
                .apply_release(
                    &challenge,
                    ManagedKernelQuiescenceOutcome::Stopped,
                    1,
                    || current_idle(&transitions),
                )
                .is_err(),
            "conflicting outcome cannot replace durable cancellation"
        );
        let conflicting = ManagedKernelQuiescenceChallenge {
            nonce: "nonce-conflict".into(),
            ..challenge.clone()
        };
        assert!(
            restored
                .apply_release(
                    &conflicting,
                    ManagedKernelQuiescenceOutcome::KeepRunning,
                    1,
                    || current_idle(&transitions),
                )
                .is_err(),
            "challenge identity cannot be rebound after cancellation"
        );
        cleanup(&path, store);
    }

    #[test]
    fn durable_fence_restores_before_admission_and_lost_ack_is_idempotent() {
        let (path, store, transitions, gate, mutation_lock) = fixture("restore-fence");
        let challenge = challenge("challenge-1", "nonce-1");
        gate.confirm_activity_report(
            challenge.idle_sequence,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        assert!(gate
            .reserve_if_current(challenge.clone(), || current_idle(&transitions))
            .expect("reserve current idle"));
        drop(gate);

        let restored =
            ManagedKernelQuiescenceGate::restore(store.clone(), "kernel-1".into(), mutation_lock)
                .expect("restore persisted fence");
        assert!(restored.admission_guard().is_err());
        assert!(restored
            .reserve_if_current(challenge.clone(), || current_idle(&transitions))
            .expect("lost reservation ACK retries as fenced"));
        assert!(restored.admission_guard().is_err());
        let entries = store
            .load_subject_events_by_kind("kernel-1", QUIESCENCE_EVENT_KIND, 10)
            .expect("read durable quiescence events");
        assert_eq!(
            entries.len(),
            1,
            "lost ACK retry must not append a second reservation"
        );
        cleanup(&path, store);
    }

    #[test]
    fn pre_dispatch_keep_running_tombstone_rejects_only_its_old_challenge() {
        let (path, store, transitions, gate, mutation_lock) = fixture("pre-dispatch-cancel");
        let canceled = challenge("challenge-canceled", "nonce-canceled");
        gate.confirm_activity_report(
            canceled.idle_sequence,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        gate.apply_release(
            &canceled,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            1,
            || current_idle(&transitions),
        )
        .expect("pre-dispatch cancellation should persist a no-fence tombstone");
        gate.apply_release(
            &canceled,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            1,
            || current_idle(&transitions),
        )
        .expect("exact tombstone replay is idempotent");
        assert!(
            gate.admission_guard().is_ok(),
            "tombstone must not alter open admission"
        );
        drop(gate);
        let gate =
            ManagedKernelQuiescenceGate::restore(store.clone(), "kernel-1".into(), mutation_lock)
                .expect("restore canceled challenge tombstone");
        gate.apply_release(
            &canceled,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            1,
            || current_idle(&transitions),
        )
        .expect("exact canceled tombstone ACK remains idempotent after restart");
        assert!(
            gate.apply_release(
                &challenge("unconfirmed-challenge", "nonce-unconfirmed"),
                ManagedKernelQuiescenceOutcome::KeepRunning,
                1,
                || current_idle(&transitions),
            )
            .is_err(),
            "restart must not create a new tombstone before reporter confirmation"
        );
        assert!(
            gate.admission_guard().is_ok(),
            "unconfirmed tombstone cannot affect admission"
        );
        gate.confirm_activity_report(
            canceled.idle_sequence,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        let conflicting_tuple = challenge("challenge-canceled", "nonce-conflict");
        assert!(
            gate.apply_release(
                &conflicting_tuple,
                ManagedKernelQuiescenceOutcome::KeepRunning,
                1,
                || current_idle(&transitions),
            )
            .is_err(),
            "challenge ID cannot be rebound to another nonce tuple"
        );
        assert!(!gate
            .reserve_if_current(canceled.clone(), || current_idle(&transitions))
            .expect("delayed reserve for canceled tuple is permanently busy"));

        let same_order_replay = ManagedKernelQuiescenceChallenge {
            challenge_id: "challenge-new-replay".into(),
            nonce: "nonce-new-replay".into(),
            ..canceled.clone()
        };
        assert_eq!(
            (
                same_order_replay.desired_revision,
                same_order_replay.idle_sequence
            ),
            (canceled.desired_revision, canceled.idle_sequence),
            "replacing IDs and nonce must leave the Cloud replay identity unchanged"
        );
        assert!(
            gate.apply_release(
                &same_order_replay,
                ManagedKernelQuiescenceOutcome::KeepRunning,
                1,
                || current_idle(&transitions),
            )
            .is_err(),
            "new IDs cannot replay a canceled Cloud idle identity"
        );
        assert!(!gate
            .reserve_if_current(same_order_replay, || current_idle(&transitions))
            .expect("same Cloud idle identity remains permanently busy"));
        assert!(
            gate.admission_guard().is_ok(),
            "same-order replay cannot fence admission"
        );

        let mut new_challenge = challenge("challenge-new", "nonce-new");
        new_challenge.idle_sequence = canceled.idle_sequence + 1;
        new_challenge.stop_operation_id = "stop-2".into();
        new_challenge.idle_deadline_at = "2026-09-26T00:01:00.000Z".into();
        let (local_transition_sequence, observation) =
            current_idle(&transitions).expect("read current local idle transition");
        gate.confirm_activity_report(
            new_challenge.idle_sequence,
            local_transition_sequence,
            observation,
        );
        assert!(gate
            .reserve_if_current(new_challenge.clone(), || current_idle(&transitions))
            .expect("a new confirmed Cloud idle sequence is eligible"));
        assert!(gate.admission_guard().is_err());
        gate.apply_release(
            &new_challenge,
            ManagedKernelQuiescenceOutcome::Stopped,
            1,
            || current_idle(&transitions),
        )
        .expect("new challenge may record terminal stop");
        assert!(
            gate.admission_guard().is_err(),
            "stopped challenge retains its admission fence"
        );
        gate.apply_release(
            &new_challenge,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            2,
            || current_idle(&transitions),
        )
        .expect("new challenge may be safely released");
        assert!(
            gate.admission_guard().is_ok(),
            "authoritative keep-running releases the fence"
        );
        assert!(!gate
            .reserve_if_current(canceled.clone(), || current_idle(&transitions))
            .expect("old canceled tuple remains stale after later challenge"));
        gate.apply_release(
            &canceled,
            ManagedKernelQuiescenceOutcome::KeepRunning,
            1,
            || current_idle(&transitions),
        )
        .expect("old exact release replay remains idempotent after newer challenge");
        assert!(
            gate.apply_release(
                &canceled,
                ManagedKernelQuiescenceOutcome::KeepRunning,
                2,
                || current_idle(&transitions),
            )
            .is_err(),
            "an old tombstone cannot advance its result sequence"
        );
        cleanup(&path, store);
    }

    #[test]
    fn admission_and_reservation_share_one_linearization_boundary() {
        let (path, store, transitions, gate, mutation_lock) = fixture("admission-race");
        let challenge = challenge("challenge-1", "nonce-1");
        gate.confirm_activity_report(
            challenge.idle_sequence,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        {
            let _admission = gate.admission_guard().expect("idle admission is open");
            let _mutation = mutation_lock.lock().expect("activity lock");
            transitions
                .record_current_transition(|| {
                    (
                        1,
                        crate::runtime::state::ManagedActivityCounts::in_flight(1),
                        2_000,
                    )
                })
                .expect("admitted work records its activity transition");
        }
        assert!(!gate
            .reserve_if_current(challenge, || {
                let count = 1;
                transitions.current_observation_with_sequence(count)
            })
            .expect("provider/prompt work admitted before reservation must make it busy"));
        assert!(gate.admission_guard().is_ok());
        cleanup(&path, store);
    }

    #[test]
    fn provider_store_start_launch_and_resume_seams_honor_the_durable_fence() {
        let (path, durable_store, transitions, gate, _) = fixture("provider-store-fence");
        let challenge = challenge("challenge-1", "nonce-1");
        gate.confirm_activity_report(
            challenge.idle_sequence,
            1,
            ManagedActivityObservation {
                working_agent_count: 0,
                changed_at_ms: 1_000,
            },
        );
        assert!(gate
            .reserve_if_current(challenge, || current_idle(&transitions))
            .expect("reserve current idle"));

        let providers = crate::provider::ProviderProcessServiceStore::new(
            crate::provider::ProviderProcessService::new(),
        );
        providers.set_managed_kernel_admission_gate(Some(gate));
        let request = || {
            crate::provider::LaunchProviderRequest::new(
                "session-1",
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
        };
        for error in [
            providers
                .start_run_provider_only(request())
                .expect_err("provider start must be fenced"),
            providers
                .launch_run_detached(request())
                .expect_err("detached provider launch must be fenced"),
            providers
                .resume_run_provider_only("session-1", "run-1")
                .expect_err("provider resume must be fenced"),
            providers
                .resume_run_detached("run-1")
                .expect_err("detached provider resume must be fenced"),
        ] {
            assert!(
                error.to_string().contains("fenced"),
                "unexpected error: {error}"
            );
        }
        assert!(
            providers.list_runs().is_empty(),
            "fenced calls must not reach the provider service"
        );
        cleanup(&path, durable_store);
    }
}

#[cfg(test)]
#[path = "managed_kernel_quiescence_state_restore_tests.rs"]
mod restore_tests;
