use super::*;

const PROVIDER_RUN_TERMINATE_COMPLETION_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(any(test, feature = "test-support"))]
const PROVIDER_RUN_TERMINATE_COMPLETION_TEST_TIMEOUT: Duration = Duration::from_millis(50);

impl ProviderRunActorMailbox {
    #[cfg(not(any(test, feature = "test-support")))]
    fn terminate_completion_timeout(&self) -> Duration {
        PROVIDER_RUN_TERMINATE_COMPLETION_TIMEOUT
    }

    #[cfg(any(test, feature = "test-support"))]
    fn terminate_completion_timeout(&self) -> Duration {
        if !crate::is_test_harness() || self.production_terminate_wait.load(Ordering::Relaxed) {
            PROVIDER_RUN_TERMINATE_COMPLETION_TIMEOUT
        } else {
            PROVIDER_RUN_TERMINATE_COMPLETION_TEST_TIMEOUT
        }
    }

    pub fn publish_claude_plan(
        &self,
        run: RuntimeProviderRun,
        prompt_id: String,
        tool_use_id: Option<String>,
        plan: String,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<(), String>>, DaemonError> {
        let run_id = run.id().to_string();
        let (response, receipt) = tokio::sync::oneshot::channel();
        let admission = crate::hot_reload::admit_provider_work().map_err(|reason| {
            provider_actor_enqueue_error("publish Claude plan", &run_id, reason.to_string())
        })?;
        let output_admission = self
            .closed_output_admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if output_admission.contains(&run_id) {
            return Err(provider_actor_enqueue_error(
                "publish Claude plan",
                &run_id,
                "prompt cancellation owns output settlement".into(),
            ));
        }
        let publication = self.output_publications.claim(&run_id);
        drop(output_admission);
        self.in_flight
            .mark_plan_publication_in_flight(run_id.clone());
        drop(admission);
        self.worker_for_run(&run_id)
            .try_send(ProviderRunActorCommand::PublishClaudePlan {
                run,
                prompt_id,
                tool_use_id,
                plan,
                response,
                publication,
            })
            .map_err(|error| {
                self.in_flight.clear_plan_publication_in_flight(&run_id);
                provider_actor_enqueue_error("publish Claude plan", &run_id, error.to_string())
            })?;
        self.operation_lanes.record_command_enqueued();
        Ok(receipt)
    }

    pub fn spawn_submit(
        &self,
        session_id: String,
        provider_run_id: String,
        agent_id: String,
        prompt_id: String,
        run: RuntimeProviderRun,
        envelope: PromptEnvelope,
    ) -> Result<tokio::sync::oneshot::Receiver<ProviderPromptSubmitReceipt>, DaemonError> {
        let (acceptance, receipt) = tokio::sync::oneshot::channel();
        // A planned reload that accepted its safe point admits no new work until the
        // successor serves; the guard keeps the probe and this mark in one order.
        let admission = crate::hot_reload::admit_provider_work().map_err(|reason| {
            provider_actor_enqueue_error(
                "enqueue structured prompt submit",
                &provider_run_id,
                reason.to_string(),
            )
        })?;
        if !envelope.steering {
            let mut closed = self
                .closed_output_admission
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let new_prompt = self
                .runtime_registry
                .claude_owned_process(&provider_run_id)
                .is_none_or(|process| process.clear_previous_prompt_abort_context(&prompt_id));
            if new_prompt {
                closed.remove(&provider_run_id);
            }
        }
        self.mark_structured_prompt_io_in_flight(provider_run_id.clone());
        drop(admission);
        #[cfg(any(test, feature = "test-support"))]
        let recorded_submit = (
            provider_run_id.clone(),
            prompt_id.clone(),
            envelope.visible_user_prompt.clone(),
        );
        let sender = self.worker_for_run(&provider_run_id);
        match sender.try_send(ProviderRunActorCommand::Submit {
            session_id,
            provider_run_id: provider_run_id.clone(),
            agent_id,
            prompt_id,
            run,
            envelope,
            acceptance,
        }) {
            Ok(()) => {
                #[cfg(any(test, feature = "test-support"))]
                self.recorded_submits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(recorded_submit);
                self.operation_lanes.record_command_enqueued();
                Ok(receipt)
            }
            Err(error) => {
                self.operation_lanes.record_enqueue_rejection();
                self.clear_structured_prompt_io_in_flight(&provider_run_id);
                let error_message = error.to_string();
                crate::logging::error_with_fields(
                    "daemon.provider_run_actor",
                    "structured prompt submit command enqueue failed",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "error": error_message,
                    }),
                );
                Err(provider_actor_enqueue_error(
                    "enqueue structured prompt submit",
                    &provider_run_id,
                    error_message,
                ))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_utility(
        &self,
        provider_run_id: String,
        run: RuntimeProviderRun,
        envelope: PromptEnvelope,
        timeout: std::time::Duration,
        policy: ProviderUtilityExecutionPolicy,
        admission: Option<crate::provider::ProviderUtilityAdmission>,
        stop: Option<crate::provider::UtilityStop>,
    ) -> Result<std::sync::mpsc::Receiver<Result<String, DaemonError>>, DaemonError> {
        let reload_admission = crate::hot_reload::admit_provider_work().map_err(|reason| {
            provider_actor_enqueue_error(
                "enqueue provider utility",
                &provider_run_id,
                reason.to_string(),
            )
        })?;
        let worker_key = if policy.is_metadata_only() {
            metadata_utility_worker_key(&provider_run_id)
        } else {
            provider_run_id.clone()
        };
        self.mark_structured_prompt_io_in_flight(worker_key.clone());
        drop(reload_admission);
        let sender = self.worker_for_run(&worker_key);
        let (response_tx, response_rx) = std::sync::mpsc::channel();
        match sender.try_send(ProviderRunActorCommand::Utility {
            provider_run_id: worker_key.clone(),
            run,
            envelope,
            timeout,
            policy,
            admission,
            cancellation: policy
                .is_metadata_only()
                .then(|| self.utility_cancellations.for_run(&provider_run_id, stop)),
            response: response_tx,
        }) {
            Ok(()) => self.operation_lanes.record_command_enqueued(),
            Err(error) => {
                self.operation_lanes.record_enqueue_rejection();
                self.clear_structured_prompt_io_in_flight(&worker_key);
                return Err(provider_actor_enqueue_error(
                    "enqueue structured utility prompt",
                    &provider_run_id,
                    error.to_string(),
                ));
            }
        }
        Ok(response_rx)
    }

    pub fn spawn_abort(
        &self,
        session_id: String,
        provider_run_id: String,
        prompt_id: String,
        run: RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        // Never refused for a planned reload: the cancellation state is committed before
        // this call, so a refusal would leave the prompt Cancelling with no abort queued.
        // One that lands between the safe point and the commit spoils that safe point.
        let admission = crate::hot_reload::admit_abort();
        #[cfg(unix)]
        if crate::hot_reload::handing_over() {
            // Row 637: Stop landed after the reload committed its safe point; record it so the
            // handed-over provider retires on the replacement kernel instead of being adopted.
            crate::hot_reload::note_deferred_stop(&provider_run_id);
        }
        self.utility_cancellations.cancel(&provider_run_id);
        self.mark_structured_prompt_io_in_flight(provider_run_id.clone());
        drop(admission);
        let sender = self.worker_for_run(&provider_run_id);
        match sender.try_send(ProviderRunActorCommand::Abort {
            session_id,
            provider_run_id: provider_run_id.clone(),
            prompt_id,
            run,
        }) {
            Ok(()) => {
                self.operation_lanes.record_command_enqueued();
                Ok(())
            }
            Err(error) => {
                self.operation_lanes.record_enqueue_rejection();
                self.clear_structured_prompt_io_in_flight(&provider_run_id);
                let error_message = error.to_string();
                crate::logging::error_with_fields(
                    "daemon.provider_run_actor",
                    "structured prompt abort command enqueue failed",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "error": error_message,
                    }),
                );
                Err(provider_actor_enqueue_error(
                    "enqueue structured prompt abort",
                    &provider_run_id,
                    error_message,
                ))
            }
        }
    }

    pub fn spawn_terminate(
        &self,
        provider_run_id: String,
        run: RuntimeProviderRun,
        ending: super::RunEnding,
    ) {
        let reply = self.begin_terminate(provider_run_id.clone(), run, ending);
        self.finish_terminate(&provider_run_id, reply, std::time::Instant::now());
    }

    pub(in crate::provider) fn begin_terminate(
        &self,
        provider_run_id: String,
        run: RuntimeProviderRun,
        ending: super::RunEnding,
    ) -> Option<mpsc::Receiver<()>> {
        self.utility_cancellations.cancel(&provider_run_id);
        self.operation_lanes.forget(&provider_run_id);
        let (sender, metadata_sender) = {
            let mut workers = self
                .workers
                .lock()
                .expect("provider run actor worker map poisoned");
            let metadata_sender = workers.remove(&metadata_utility_worker_key(&provider_run_id));
            let sender = workers
                .remove(&provider_run_id)
                .unwrap_or_else(|| self.worker_deps().spawn(provider_run_id.clone()));
            (sender, metadata_sender)
        };
        if let Some(metadata_sender) = metadata_sender {
            let _ = metadata_sender.try_send(ProviderRunActorCommand::Stop);
        }
        let publication = self.output_publications.claim(&provider_run_id);
        let (completion_tx, completion_rx) = mpsc::channel();
        match sender.try_send(ProviderRunActorCommand::Terminate {
            provider_run_id: provider_run_id.clone(),
            run,
            ending,
            completion: completion_tx,
            publication,
        }) {
            Ok(()) => {
                self.operation_lanes.record_command_enqueued();
                Some(completion_rx)
            }
            Err(error) => {
                self.operation_lanes.record_enqueue_rejection();
                self.clear_structured_prompt_io_in_flight(&provider_run_id);
                self.clear_runtime(&provider_run_id);
                crate::logging::error_with_fields(
                    "daemon.provider_run_actor",
                    "provider run actor terminate command enqueue failed",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "error": error.to_string(),
                    }),
                );
                None
            }
        }
    }

    pub(in crate::provider) fn finish_terminate(
        &self,
        provider_run_id: &str,
        reply: Option<mpsc::Receiver<()>>,
        started: std::time::Instant,
    ) {
        let Some(completion_rx) = reply else {
            return;
        };
        if let Err(error) = completion_rx.recv_timeout(
            self.terminate_completion_timeout()
                .saturating_sub(started.elapsed()),
        ) {
            crate::logging::error_with_fields(
                "daemon.provider_run_actor",
                "provider run actor terminate command did not complete before cleanup",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "error": error.to_string(),
                }),
            );
            // The structured runtime owns persistent provider children. If its
            // worker cannot acknowledge termination, dropping the runtime slot
            // is the final teardown authority and prevents an orphan process.
            self.clear_runtime(provider_run_id);
        }
    }

    pub fn spawn_selection_sync(
        &self,
        provider_run_id: String,
        run: RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let sender = self.worker_for_run(&provider_run_id);
        match sender.try_send(ProviderRunActorCommand::SyncSelection {
            provider_run_id: provider_run_id.clone(),
            run,
        }) {
            Ok(()) => {
                self.operation_lanes.record_command_enqueued();
                Ok(())
            }
            Err(error) => {
                self.operation_lanes.record_enqueue_rejection();
                let error_message = error.to_string();
                crate::logging::error_with_fields(
                    "daemon.provider_run_actor",
                    "provider run selection sync command enqueue failed",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "error": error_message,
                    }),
                );
                Err(provider_actor_enqueue_error(
                    "enqueue provider run selection sync",
                    &provider_run_id,
                    error_message,
                ))
            }
        }
    }

    pub fn spawn_output_poll(
        &self,
        provider_run_id: String,
        run: RuntimeProviderRun,
    ) -> Result<bool, DaemonError> {
        let output_admission = self
            .closed_output_admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if output_admission.contains(&provider_run_id) {
            return Ok(false);
        }

        // While a planned reload holds admission closed no poll starts: the next one
        // runs in the successor.
        let Ok(admission) = crate::hot_reload::admit_provider_work() else {
            return Ok(false);
        };
        let marked = self.mark_structured_output_poll_in_flight(provider_run_id.clone());
        drop(admission);
        if !marked {
            return Ok(false);
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.manual_output_polls.load(Ordering::Relaxed) {
            // Injected completions own this fixture's poll. Do not race them
            // with a real adapter request to its deliberately fake endpoint.
            self.operation_lanes.record_command_enqueued();
            return Ok(true);
        }
        let publication = self.output_publications.claim(&provider_run_id);
        drop(output_admission);
        let sender = self.worker_for_run(&provider_run_id);
        match sender.try_send(ProviderRunActorCommand::PollOutput {
            provider_run_id: provider_run_id.clone(),
            run,
            output_poll_delay: self.output_poll_delay_for_run(&provider_run_id),
            publication,
        }) {
            Ok(()) => {
                self.operation_lanes.record_command_enqueued();
                Ok(true)
            }
            Err(error) => {
                self.operation_lanes.record_enqueue_rejection();
                self.clear_structured_output_poll_in_flight(&provider_run_id);
                let error_message = error.to_string();
                crate::logging::error_with_fields(
                    "daemon.provider_run_actor",
                    "provider run output poll command enqueue failed",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "error": error_message,
                    }),
                );
                Err(provider_actor_enqueue_error(
                    "enqueue provider run output poll",
                    &provider_run_id,
                    error_message,
                ))
            }
        }
    }

    fn output_poll_delay_for_run(&self, run_id: &str) -> Duration {
        self.output_poll_delays
            .lock()
            .expect("provider output poll delay map poisoned")
            .get(run_id)
            .copied()
            .unwrap_or_default()
    }

    pub fn stop_run(&self, provider_run_id: &str) {
        self.utility_cancellations
            .cancel_and_forget(provider_run_id);
        self.operation_lanes.forget(provider_run_id);
        self.output_poll_delays
            .lock()
            .expect("provider output poll delay map poisoned")
            .remove(provider_run_id);
        let (sender, metadata_sender) = {
            let mut workers = self
                .workers
                .lock()
                .expect("provider run actor worker map poisoned");
            let metadata_sender = workers.remove(&metadata_utility_worker_key(provider_run_id));
            (workers.remove(provider_run_id), metadata_sender)
        };
        if let Some(sender) = sender {
            match sender.try_send(ProviderRunActorCommand::Stop) {
                Ok(()) => self.operation_lanes.record_command_enqueued(),
                Err(_) => self.operation_lanes.record_enqueue_rejection(),
            }
        }
        if let Some(metadata_sender) = metadata_sender {
            let _ = metadata_sender.try_send(ProviderRunActorCommand::Stop);
        }
    }

    pub fn drain_finished_submits(&self) -> Vec<FinishedProviderPromptSubmitJob> {
        drain_finished_submits(&self.finished_submits)
    }

    pub fn schedule_finished_submit_retry(&self, mut finished: FinishedProviderPromptSubmitJob) {
        finished.settlement_retry_attempt = finished.settlement_retry_attempt.saturating_add(1);
        let delay = std::time::Duration::from_millis(
            crate::durable_state::durable_settlement_retry_delay_ms(
                finished.settlement_retry_attempt,
            ),
        );
        let provider_run_id = finished.provider_run_id.clone();
        let finished_submits = std::sync::Arc::clone(&self.finished_submits);
        let completion_signal = self.completion_signal.clone();
        schedule_provider_settlement_retry(delay, move || {
            push_finished_submit(&finished_submits, finished);
            completion_signal.record_completion(&provider_run_id);
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn inject_finished_abort_for_test(&self, finished: FinishedProviderPromptAbortJob) {
        crate::provider::run_actor::finished_jobs::push_finished_abort(
            &self.finished_aborts,
            finished,
        );
    }

    pub fn drain_finished_aborts(&self) -> Vec<FinishedProviderPromptAbortJob> {
        drain_finished_aborts(&self.finished_aborts)
    }

    pub fn drain_finished_selection_syncs(&self) -> Vec<FinishedProviderRunSelectionSyncJob> {
        drain_finished_selection_syncs(&self.finished_selection_syncs)
    }

    pub fn drain_finished_output_polls(&self) -> Vec<FinishedProviderOutputPollJob> {
        drain_finished_output_polls(&self.finished_output_polls)
    }

    pub fn drain_finished_output_polls_for_run(
        &self,
        run_id: &str,
    ) -> Vec<FinishedProviderOutputPollJob> {
        super::finished_jobs::drain_finished_output_polls_for_run(
            &self.finished_output_polls,
            run_id,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn push_finished_submit_for_test(&self, finished: FinishedProviderPromptSubmitJob) {
        let provider_run_id = finished.provider_run_id.clone();
        push_finished_submit(&self.finished_submits, finished);
        self.completion_signal.record_completion(&provider_run_id);
    }

    pub fn schedule_finished_output_poll_retry(&self, mut finished: FinishedProviderOutputPollJob) {
        finished.settlement_retry_attempt = finished.settlement_retry_attempt.saturating_add(1);
        let delay = std::time::Duration::from_millis(
            crate::durable_state::durable_settlement_retry_delay_ms(
                finished.settlement_retry_attempt,
            ),
        );
        let provider_run_id = finished.provider_run_id.clone();
        let finished_output_polls = std::sync::Arc::clone(&self.finished_output_polls);
        let completion_signal = self.completion_signal.clone();
        let publications = self.output_publications.clone();
        schedule_provider_settlement_retry(delay, move || {
            push_finished_output_poll(&finished_output_polls, &publications, finished);
            completion_signal.record_completion(&provider_run_id);
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn push_finished_output_poll_for_test(&self, finished: FinishedProviderOutputPollJob) {
        let provider_run_id = finished.provider_run_id.clone();
        if self.manual_output_polls.load(Ordering::Relaxed) {
            self.clear_structured_output_poll_in_flight(&provider_run_id);
        }
        push_finished_output_poll(
            &self.finished_output_polls,
            &self.output_publications,
            finished,
        );
        self.completion_signal.record_completion(&provider_run_id);
    }

    pub fn worker_for_run(
        &self,
        provider_run_id: &str,
    ) -> tokio_mpsc::Sender<ProviderRunActorCommand> {
        let mut workers = self
            .workers
            .lock()
            .expect("provider run actor worker map poisoned");
        workers
            .entry(provider_run_id.to_string())
            .or_insert_with(|| self.worker_deps().spawn(provider_run_id.to_string()))
            .clone()
    }

    fn worker_deps(&self) -> ProviderRunWorkerDeps {
        ProviderRunWorkerDeps {
            native_interaction_bridge: self.native_interaction_bridge.clone(),
            runtime_registry: self.runtime_registry.clone(),
            in_flight: self.in_flight.clone(),
            finished_submits: Arc::clone(&self.finished_submits),
            finished_aborts: Arc::clone(&self.finished_aborts),
            finished_selection_syncs: Arc::clone(&self.finished_selection_syncs),
            finished_output_polls: Arc::clone(&self.finished_output_polls),
            output_publications: self.output_publications.clone(),
            completion_signal: self.completion_signal.clone(),
            output_poll_delays: Arc::clone(&self.output_poll_delays),
            blocking_executor_permits: Arc::clone(&self.blocking_executor_permits),
        }
    }
}

fn metadata_utility_worker_key(provider_run_id: &str) -> String {
    format!("{provider_run_id}::metadata")
}

fn schedule_provider_settlement_retry(
    delay: std::time::Duration,
    retry: impl FnOnce() + Send + 'static,
) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            tokio::time::sleep(delay).await;
            retry();
        });
    } else {
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            retry();
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::error::DaemonError;
    use crate::provider::RuntimeProviderRun;

    use super::*;

    #[tokio::test]
    async fn stop_run_removes_worker_and_lane_registration() {
        let mailbox = ProviderRunActorMailbox::default();
        let _sender = mailbox.worker_for_run("run-1");
        let permit = mailbox.operation_lanes.acquire("run-1").await;
        mailbox.mark_structured_prompt_io_in_flight("run-1".to_string());
        assert!(mailbox.mark_structured_output_poll_in_flight("run-1".to_string()));
        assert_eq!(
            mailbox
                .workers
                .lock()
                .expect("worker map should not be poisoned")
                .len(),
            1
        );
        assert_eq!(
            mailbox
                .operation_lanes
                .lanes
                .lock()
                .expect("lane map should not be poisoned")
                .len(),
            1
        );
        assert!(mailbox.structured_prompt_io_in_flight("run-1"));

        mailbox.clear_runtime("run-1");
        mailbox.stop_run("run-1");
        assert_eq!(
            mailbox
                .operation_lanes
                .lanes
                .lock()
                .expect("lane map should not be poisoned")
                .len(),
            1,
            "an active lane must not be forgotten during teardown"
        );
        drop(permit);

        assert_eq!(
            mailbox
                .workers
                .lock()
                .expect("worker map should not be poisoned")
                .len(),
            0
        );
        assert_eq!(
            mailbox
                .operation_lanes
                .lanes
                .lock()
                .expect("lane map should not be poisoned")
                .len(),
            0
        );
        assert!(!mailbox.structured_prompt_io_in_flight("run-1"));
        assert!(!mailbox.structured_output_poll_in_flight("run-1"));
        assert_eq!(
            mailbox.operation_lanes.health_snapshot().enqueued_commands,
            1
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminate_completes_while_the_calling_runtime_thread_is_blocked() {
        let mailbox = ProviderRunActorMailbox::default();
        let run = runtime_run("run-terminate");

        mailbox.spawn_terminate(
            "run-terminate".to_string(),
            run,
            super::super::RunEnding::Ended,
        );

        assert!(!mailbox
            .workers
            .lock()
            .expect("worker map should not be poisoned")
            .contains_key("run-terminate"));
    }

    #[test]
    fn row2879_room_stop_reaches_every_worker_before_waiting_for_the_first() {
        use crate::provider::{LaunchProviderRequest, ProviderProcessService, RunEnding};
        let mut service = ProviderProcessService::new();
        let mailbox = service.run_actor_mailbox();
        mailbox.wait_for_terminate_like_production_in_tests();
        let mut lanes = Vec::new();
        for agent in ["first", "second"] {
            let run = service
                .launch_run_detached(
                    LaunchProviderRequest::new("s", "dev-stub", "stub", "default", "test")
                        .with_agent_id(agent),
                )
                .unwrap();
            let (sender, lane) = tokio_mpsc::channel(1);
            mailbox
                .workers
                .lock()
                .unwrap()
                .insert(run.id().into(), sender);
            lanes.push(lane);
        }
        let closing = std::thread::spawn(move || {
            service.terminate_session_runs_provider_only("s", RunEnding::Ended)
        });
        // Withhold both answers until both stop commands are present.
        let until = std::time::Instant::now() + Duration::from_secs(3);
        while lanes.iter().any(|lane| lane.is_empty()) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let together = lanes.iter().all(|lane| !lane.is_empty());
        for lane in &mut lanes {
            if let Ok(ProviderRunActorCommand::Terminate { completion, .. }) = lane.try_recv() {
                let _ = completion.send(());
            }
        }
        drop(lanes);
        let outcome = closing.join().unwrap().unwrap();
        assert_eq!(outcome.runs().len(), 2);
        assert!(
            together,
            "the second worker was blocked behind the first acknowledgement"
        );
    }

    #[test]
    fn terminate_timeout_force_clears_structured_runtime_bookkeeping() {
        let mailbox = ProviderRunActorMailbox::default();
        let (sender, _receiver) = tokio_mpsc::channel(1);
        mailbox
            .workers
            .lock()
            .expect("worker map should not be poisoned")
            .insert("run-timeout".to_string(), sender);
        mailbox.mark_structured_prompt_io_in_flight("run-timeout".to_string());
        assert!(mailbox.mark_structured_output_poll_in_flight("run-timeout".to_string()));

        mailbox.spawn_terminate(
            "run-timeout".to_string(),
            runtime_run("run-timeout"),
            super::super::RunEnding::Ended,
        );

        assert!(!mailbox.structured_prompt_io_in_flight("run-timeout"));
        assert!(!mailbox.structured_output_poll_in_flight("run-timeout"));
    }

    // Terminating a run whose compaction was still running publishes its failure through the
    // finished output polls before the runtime is cleared: nothing polls it afterwards.
    #[test]
    fn terminating_a_run_in_the_middle_of_a_compaction_publishes_its_failure() {
        use crate::provider::{
            AgentEndpointMode, ContextCompaction, LaunchProviderRequest, ProviderLaunchResult,
        };
        let worktree = crate::test_support::TestWorktree::new("claude-compaction-terminate");
        let run = RuntimeProviderRun::new(
            "run-compaction-terminate",
            &LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "claude-fixture".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                pty_args: vec![
                    "-c".to_string(),
                    r#"printf '{"type":"system","subtype":"status","status":"compacting","compact_output_chars":0}\n'; while IFS= read -r line; do :; done"#
                        .to_string(),
                    "fixture".to_string(),
                ],
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: None,
            },
        );
        let mut binding = crate::provider::initialize_claude_runtime(&run).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut running = 0;
        while running == 0 {
            let batch = crate::provider::drain_claude_events(&run, &mut binding.state).unwrap();
            running += batch
                .chunks
                .iter()
                .filter(|chunk| chunk.kind == crate::terminal::TerminalOutputKind::ContextCompacted)
                .count();
            assert!(
                std::time::Instant::now() < deadline,
                "the compaction should start"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mailbox = ProviderRunActorMailbox::default();
        mailbox.wait_for_terminate_like_production_in_tests();
        mailbox.insert_claude_runtime(run.id().to_string(), binding.state);

        mailbox.spawn_terminate(
            run.id().to_string(),
            run.clone(),
            super::super::RunEnding::Ended,
        );

        let published = mailbox
            .drain_finished_output_polls_for_run(run.id())
            .into_iter()
            .filter_map(|job| job.result.ok().flatten())
            .flat_map(|batch| batch.chunks)
            .filter(|chunk| chunk.kind == crate::terminal::TerminalOutputKind::ContextCompacted)
            .map(|chunk| {
                (
                    chunk.merge_key.unwrap(),
                    serde_json::from_slice::<ContextCompaction>(&chunk.bytes).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(published.len(), 1, "{published:?}");
        assert_eq!(
            published[0].0,
            "claude:run-compaction-terminate:compaction:0"
        );
        assert!(matches!(published[0].1, ContextCompaction::Failed { .. }));
    }

    #[tokio::test]
    async fn finished_output_poll_wakes_completion_waiters() {
        let mailbox = ProviderRunActorMailbox::default();
        let signal = mailbox.completion_signal();
        let sequence = signal.sequence();

        mailbox.push_finished_output_poll_for_test(FinishedProviderOutputPollJob {
            prompt_identity: crate::provider::ProviderOutputPromptIdentity::InFlightPoll,
            publication: None,
            provider_run_id: "run-1".to_string(),
            result: Ok(None),
            settlement_retry_attempt: 0,
        });

        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            signal.wait_for_change_after(sequence),
        )
        .await
        .expect("finished structured output poll should wake completion waiters");
        assert_eq!(
            signal.take_ready_provider_run_ids(),
            ["run-1".to_string()].into_iter().collect()
        );
        assert!(signal.take_ready_provider_run_ids().is_empty());
        assert_eq!(mailbox.drain_finished_output_polls().len(), 1);
    }

    #[tokio::test]
    async fn a_poll_counts_as_in_flight_until_its_result_can_be_drained() {
        let mailbox = ProviderRunActorMailbox::default();
        let finished = Arc::clone(&mailbox.finished_output_polls);
        // The worker runs the poll but cannot store its result yet.
        let (holding, held) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _held = finished.lock().expect("finished poll list not poisoned");
            holding.send(()).expect("test is waiting");
            let _ = released.recv();
        });
        held.recv().expect("the list is held");
        assert!(mailbox
            .spawn_output_poll("run-1".to_string(), runtime_run("run-1"))
            .expect("poll should enqueue"));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            mailbox.any_output_poll_in_flight(),
            "a poll whose result nobody could apply yet no longer counts as in flight"
        );
        release.send(()).expect("holder is waiting");
        holder.join().expect("holder ends");
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while mailbox.any_output_poll_in_flight() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the poll should finish");
        assert_eq!(mailbox.drain_finished_output_polls().len(), 1);
    }

    #[test]
    fn provider_run_actor_health_counts_enqueue_rejections() {
        let lanes = ProviderRunOperationLanes::default();
        lanes.record_command_enqueued();
        lanes.record_enqueue_rejection();

        let snapshot = lanes.health_snapshot();

        assert_eq!(snapshot.enqueued_commands, 1);
        assert_eq!(snapshot.enqueue_rejections, 1);
    }

    fn mailbox_with_full_run_queue(run_id: &str) -> ProviderRunActorMailbox {
        let mailbox = ProviderRunActorMailbox::default();
        let (sender, _receiver) = tokio_mpsc::channel(1);
        sender
            .try_send(ProviderRunActorCommand::Stop)
            .expect("test provider run queue should accept first command");
        mailbox
            .workers
            .lock()
            .expect("worker map should not be poisoned")
            .insert(run_id.to_string(), sender);
        mailbox
    }

    fn runtime_run(run_id: &str) -> RuntimeProviderRun {
        RuntimeProviderRun::from_control_capability_inference(
            run_id,
            "session-1".to_string(),
            Some("agent-1".to_string()),
            "codex".to_string(),
        )
    }

    fn assert_local_transport_operation(error: DaemonError, expected_operation: &'static str) {
        match error {
            DaemonError::LocalTransport { operation, .. } => {
                assert_eq!(operation, expected_operation);
            }
            error => panic!("unexpected error: {error}"),
        }
    }

    #[test]
    fn structured_submit_enqueue_failure_is_reported_and_clears_in_flight_state() {
        let mailbox = mailbox_with_full_run_queue("run-1");

        let error = mailbox
            .spawn_submit(
                "session-1".to_string(),
                "run-1".to_string(),
                "agent-1".to_string(),
                "prompt-1".to_string(),
                runtime_run("run-1"),
                crate::prompt_assembly::PromptEnvelope::new(
                    "hello",
                    "",
                    Vec::new(),
                    crate::prompt_assembly::PromptManifest::default(),
                ),
            )
            .expect_err("full provider actor queue should reject submit");

        assert!(!mailbox.structured_prompt_io_in_flight("run-1"));
        assert_eq!(
            mailbox.operation_lanes.health_snapshot().enqueue_rejections,
            1
        );
        assert_local_transport_operation(error, "enqueue structured prompt submit");
    }

    #[test]
    fn structured_abort_enqueue_failure_is_reported_and_clears_in_flight_state() {
        let mailbox = mailbox_with_full_run_queue("run-1");

        let error = mailbox
            .spawn_abort(
                "session-1".to_string(),
                "run-1".to_string(),
                "prompt-1".to_string(),
                runtime_run("run-1"),
            )
            .expect_err("full provider actor queue should reject abort");

        assert!(!mailbox.structured_prompt_io_in_flight("run-1"));
        assert_eq!(
            mailbox.operation_lanes.health_snapshot().enqueue_rejections,
            1
        );
        assert_local_transport_operation(error, "enqueue structured prompt abort");
    }

    #[test]
    fn structured_output_poll_enqueue_failure_is_reported_and_clears_in_flight_state() {
        let mailbox = mailbox_with_full_run_queue("run-1");

        let error = mailbox
            .spawn_output_poll("run-1".to_string(), runtime_run("run-1"))
            .expect_err("full provider actor queue should reject output poll");

        assert!(!mailbox.structured_output_poll_in_flight("run-1"));
        assert_eq!(
            mailbox.operation_lanes.health_snapshot().enqueue_rejections,
            1
        );
        assert_local_transport_operation(error, "enqueue provider run output poll");
    }

    #[test]
    fn selection_sync_enqueue_failure_is_reported() {
        let mailbox = mailbox_with_full_run_queue("run-1");

        let error = mailbox
            .spawn_selection_sync("run-1".to_string(), runtime_run("run-1"))
            .expect_err("full provider actor queue should reject selection sync");

        assert_eq!(
            mailbox.operation_lanes.health_snapshot().enqueue_rejections,
            1
        );
        assert_local_transport_operation(error, "enqueue provider run selection sync");
    }
}
