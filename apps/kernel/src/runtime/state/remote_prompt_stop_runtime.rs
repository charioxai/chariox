// SPDX-License-Identifier: AGPL-3.0-only

//! A person's Stop ends a leased turn at home, whatever its worker does.
//!
//! The worker gets [`STOP_WORKER_ANSWER_GRACE`] to end the turn itself, which keeps its last
//! output. After that the home ends it and stores that it still owes the worker a stop for that
//! run (`leased_worker_stop_obligation`). A home that restarted gives it up to
//! [`STOP_AFTER_RESTART_GRACE`]: it has no connection to the worker yet. The worker's own ending,
//! or the relay's word that the worker is away, ends the turn before that. The turn is over then: a
//! late answer or receipt of the run finds no turn of that name and opens none, and late output is
//! kept in the ended turn (`stopped_turn_rest_runtime`).
use super::leased_worker_stop_obligation::{same_stop, worker_did_not_settle};
use super::remote_prompt_projection_drain_runtime::COMPLETED_RECEIPT_PROJECTION_DRAIN_LIMIT;
use super::*;
use crate::durable_state::agent_lifecycle::UnstoppedWorkerRun;
use crate::session::{DurablePromptDeliveryPhase, PromptStatus};

/// How long Stop waits for the worker before the home ends the turn.
pub(super) const STOP_WORKER_ANSWER_GRACE: std::time::Duration =
    std::time::Duration::from_millis(500);

/// The longest wait for a stop pressed before this program started. The turn may have ended over
/// there meanwhile, with its last output kept. Why 3 seconds: live, on a busy computer, the worker's
/// first answer came 1 to 2 seconds after the start, and the stop, its refusal and the kept output
/// took up to another second, because every agent asks at once. An answer that comes within this
/// time ends the turn itself; a later one is added to the ended turn. With less time that would be
/// the usual case; with more a person waits longer for a worker that is connected and says nothing.
pub(super) const STOP_AFTER_RESTART_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// From then on the relay's word that the worker is not connected ends such a turn. Not from the
/// start: after an outage both machines connect again, and the relay says it of a worker that is
/// back half a second later. A worker pauses up to 15 seconds between two attempts, so one that
/// comes back can still be later than any wait here: its answer is added to the ended turn.
const STOP_AWAY_AFTER_RESTART: std::time::Duration = std::time::Duration::from_millis(1_250);
const STOP_AWAY_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// How long the next message waits for a worker that is away, or that still ends the run stopped
/// before it, as long as a message is retried for a worker that is not connected.
const EARLIER_RUN_STOP_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);
const EARLIER_RUN_STOP_POLL: std::time::Duration = std::time::Duration::from_millis(200);

/// Its message is the sentence the person reads.
pub(super) const EARLIER_RUN_NOT_STOPPED_OPERATION: &str = "wait for a stopped remote run";

/// Stop's own request and its grace timer both end the turn: one after the other, so the second
/// finds it over.
static ENDING_STOPPED_PROMPT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The stopped turns whose time limit runs, by session and prompt.
pub(super) type StopLimits =
    std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<(String, String), usize>>>;

struct RunningStopLimit(StopLimits, (String, String));

impl RunningStopLimit {
    fn start(limits: &StopLimits, session_id: &str, prompt_id: &str) -> Self {
        let turn = (session_id.to_string(), prompt_id.to_string());
        *limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(turn.clone())
            .or_default() += 1;
        Self(limits.clone(), turn)
    }
}

impl Drop for RunningStopLimit {
    fn drop(&mut self) {
        let mut limits = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(running) = limits.get_mut(&self.1) {
            *running -= 1;
            if *running == 0 {
                limits.remove(&self.1);
            }
        }
    }
}

impl KernelRuntimeState {
    /// A Stop that goes on has a limit that ends its turn: the one that runs since it was pressed
    /// or since this program found it, or one from now on.
    pub(super) fn keep_limit_of_stopped_remote_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) {
        let runs = self
            .owned
            .remote_prompt_stop_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&(session_id.to_string(), prompt_id.to_string()));
        if !runs {
            self.end_stopped_remote_prompt_after_grace(session_id, agent_id, prompt_id);
        }
    }

    /// Ends the stopped turn at home when the worker has not ended it within the grace.
    pub(super) fn end_stopped_remote_prompt_after_grace(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) {
        self.end_stopped_remote_prompt_after(session_id, agent_id, prompt_id, false);
    }

    /// The same for a stop this program found pressed when it started.
    pub(super) fn end_stopped_remote_prompt_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) {
        self.end_stopped_remote_prompt_after(session_id, agent_id, prompt_id, true);
    }

    fn end_stopped_remote_prompt_after(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        restarted: bool,
    ) {
        self.owned.remote_prompt_stopped.notify_waiters();
        let limit =
            RunningStopLimit::start(&self.owned.remote_prompt_stop_limits, session_id, prompt_id);
        let state = self.clone();
        let (session_id, agent_id, prompt_id) = (
            session_id.to_string(),
            agent_id.to_string(),
            prompt_id.to_string(),
        );
        tokio::spawn(async move {
            let _limit = limit;
            let mut attempt = 0_u32;
            if restarted {
                let _ = tokio::time::timeout(
                    STOP_AFTER_RESTART_GRACE,
                    state.worker_known_to_be_away(&agent_id),
                )
                .await;
            }
            loop {
                if !restarted || attempt > 0 {
                    tokio::time::sleep(STOP_WORKER_ANSWER_GRACE).await;
                }
                match state.end_stopped_remote_prompt(&session_id, &agent_id, &prompt_id) {
                    Ok(_) => return,
                    Err(error) => {
                        attempt = attempt.saturating_add(1);
                        if attempt == 1 || attempt.is_multiple_of(60) {
                            crate::logging::warn_with_fields(
                                "daemon.remote_prompt_dispatch",
                                "could not end a stopped remote prompt at home yet; retrying",
                                serde_json::json!({
                                    "session_id": session_id,
                                    "agent_id": agent_id,
                                    "prompt_id": prompt_id,
                                    "attempt": attempt,
                                    "error": error.to_string(),
                                }),
                            );
                        }
                    }
                }
            }
        });
    }

    /// Resolves when the relay says that the agent's worker is not connected, some time after this
    /// program started. A worker that is silent, or a relay out of reach, is not known to be away.
    async fn worker_known_to_be_away(&self, agent_id: &str) {
        tokio::time::sleep(STOP_AWAY_AFTER_RESTART).await;
        loop {
            let binding = self
                .owned
                .agent_store
                .get_agent(agent_id)
                .ok()
                .and_then(|agent| agent.remote_execution().cloned());
            if let Some(binding) = binding {
                let asked = self
                    .peer_request_to_worker(
                        binding,
                        crate::transport::relay_peer::RelayPeerRequest::Ping {
                            value: "stopped-turn".to_string(),
                        },
                    )
                    .await;
                if matches!(
                    asked,
                    Ok(Err(DaemonError::RelayTransport { code, .. })) if code == "target_not_connected"
                ) {
                    return;
                }
            }
            tokio::time::sleep(STOP_AWAY_POLL).await;
        }
    }

    /// Ends the turn at home now. `None`: no turn of that name is being stopped any more.
    pub(super) fn end_stopped_remote_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        let _ending = ENDING_STOPPED_PROMPT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return Ok(None);
        };
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|prompt| {
                prompt.id() == prompt_id && prompt.status() == PromptStatus::Cancelling
            })
        else {
            return Ok(None);
        };
        let Some(binding) = self
            .owned
            .agent_store
            .get_agent(agent_id)?
            .remote_execution()
            .cloned()
        else {
            return Ok(None);
        };
        let run = prompt
            .durable_delivery_provider_run_id()
            .filter(|run| !run.trim().is_empty())
            .unwrap_or_default()
            .to_string();
        crate::logging::info_with_fields(
            "daemon.remote_prompt_dispatch",
            "ending a stopped remote prompt at home; its worker has not ended it",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "prompt_id": prompt_id,
                "worker_kernel_id": binding.worker_kernel_id,
                "leased_agent_id": binding.leased_agent_id,
                "provider_run_id": run,
            }),
        );
        if !run.is_empty() {
            let projected =
                crate::provider::projected_leased_provider_run_id(&binding.leased_agent_id, &run);
            self.owned.end_open_provider_tools(
                session_id,
                &projected,
                agent_id,
                crate::app::ProviderToolEnding::Cancelled,
            )?;
            // The run itself may live on and take the next message: only its worker says that it
            // ended, and an ended run stays ended here.
            self.owned.clear_prompt_activity(&projected);
        }
        // Stored before the end: once the turn is over nothing else names the worker's run. A
        // prompt that was never sent has none. What the worker still holds of the turn goes into
        // the numbers kept free here, after the turn's last row and before the one that ends it.
        if prompt.durable_delivery_phase() != Some(DurablePromptDeliveryPhase::Accepted) {
            let rest_from = self
                .owned
                .operational_history_store
                .reserve_rest_of_ending_turn();
            self.open_worker_stop_obligation(
                session_id,
                agent_id,
                &binding,
                prompt_id,
                &run,
                Some(rest_from),
            )?;
        }
        // From here on nothing of the stopped run is written as output of the agent's turn.
        self.owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(agent_id, None)?;
        let cancellation = match self.finalize_expected_remote_prompt_cancellation_and_advance(
            session_id,
            agent_id,
            prompt.source_attachment_id(),
            Some(prompt.id()),
        ) {
            // Its worker's own ending came first.
            Err(DaemonError::NoActivePrompt { .. }) => return Ok(None),
            ended => ended?,
        };
        // A submission or receipt question of the ended turn holds the agent's claim, and the
        // next message waits behind it.
        super::remote_prompt_claim_runtime::note_remote_prompt_ended(
            &self.owned.remote_prompt_recoveries,
            session_id,
            agent_id,
        );
        self.settle_ended_prompt_soon(session_id, agent_id, prompt_id);
        Ok(Some(cancellation))
    }

    /// Resolves once `prompt_id` is no longer the agent's turn.
    pub(super) async fn remote_prompt_ended(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) {
        let Some(ended) = super::remote_prompt_claim_runtime::remote_prompt_ended_signal(
            &self.owned.remote_prompt_recoveries,
            session_id,
            agent_id,
        ) else {
            return std::future::pending().await;
        };
        loop {
            // Listens before it looks, so an ending in between is not missed.
            let ended_now = ended.notified();
            let still_active =
                self.owned
                    .session_store
                    .get_session(session_id)
                    .is_ok_and(|session| {
                        self.owned
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, agent_id)
                            .is_some_and(|prompt| prompt.id() == prompt_id)
                    });
            if !still_active {
                return;
            }
            ended_now.await;
        }
    }

    /// Before the next message goes to a worker, the worker confirms the end of the turns this
    /// home stopped there, and what is left of their output is taken. A worker that gets the
    /// message earlier queues it behind the old turn and may answer it on another run than the
    /// one it named, and it ties late output to the message it has by then. Without that
    /// confirmation the message ends with a sentence.
    pub(super) async fn stop_earlier_runs_on_worker(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
    ) -> Result<(), DaemonError> {
        let earlier = self.stops_not_over_where(|run| {
            run.binding.leased_agent_id == dispatch.leased_agent_id
                && run.home_prompt_id != dispatch.prompt_id
        })?;
        match self
            .settle_stopped_runs(earlier, Some(&dispatch.prompt_id))
            .await?
        {
            None => Ok(()),
            Some(why) => Err(DaemonError::LocalTransport {
                operation: EARLIER_RUN_NOT_STOPPED_OPERATION,
                message: format!("{why}, so this message was not sent. Send it again."),
            }),
        }
    }

    /// Settles the stop of a turn the home has just ended without waiting for the next sweep,
    /// which goes on where this ends.
    pub(super) fn settle_ended_prompt_soon(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) {
        let state = self.clone();
        let (session_id, agent_id, prompt_id) = (
            session_id.to_string(),
            agent_id.to_string(),
            prompt_id.to_string(),
        );
        tokio::spawn(async move {
            let settled = match state.stops_not_over_where(|run| {
                run.room_id == session_id
                    && run.agent_id == agent_id
                    && run.home_prompt_id == prompt_id
            }) {
                Ok(owed) => state.settle_stopped_runs(owed, None).await.map(|_| ()),
                Err(error) => Err(error),
            };
            if let Err(error) = settled {
                crate::logging::warn_with_fields(
                    "daemon.remote_prompt_dispatch",
                    "could not settle the stop of an ended remote prompt; the sweep goes on",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": prompt_id,
                        "error": error.to_string(),
                    }),
                );
            }
        });
    }

    /// The stopped runs not known to be over.
    fn stops_not_over_where(
        &self,
        wanted: impl Fn(&UnstoppedWorkerRun) -> bool,
    ) -> Result<Vec<UnstoppedWorkerRun>, DaemonError> {
        let mut runs = self.owned.durable_state_store.unstopped_worker_runs()?;
        runs.retain(wanted);
        Ok(runs)
    }

    /// Asks until every run is over and its rest is taken. `Some`: why one of them is not, once
    /// the patience is used up. A worker that said each time in all of it that it has no such turn
    /// is believed: one that restores its turns has done so by then.
    async fn settle_stopped_runs(
        &self,
        runs: Vec<UnstoppedWorkerRun>,
        next_prompt_id: Option<&str>,
    ) -> Result<Option<&'static str>, DaemonError> {
        // Counted from the end of the first round, so that every run was asked for all of it.
        let mut all_asked_at = None;
        let mut open: Vec<_> = runs.into_iter().map(|run| (run, true)).collect();
        loop {
            let mut unfinished = Vec::new();
            let mut silent = false;
            for (mut run, mut always_absent) in open {
                let known_over = self
                    .stops_not_over_where(|other| same_stop(other, &run))?
                    .is_empty();
                let asked = if known_over {
                    AskedWorker {
                        answer: WorkerStopAnswer::Stopped,
                        worker_provider_run_id: Some(run.worker_provider_run_id.clone())
                            .filter(|run| !run.is_empty()),
                    }
                } else {
                    self.ask_worker_to_stop(&run).await
                };
                run.taken |= asked.answer == WorkerStopAnswer::Stopping;
                let answer = self
                    .take_rest_of_stopped_run(&run, asked, next_prompt_id)
                    .await?;
                silent |= answer == WorkerStopAnswer::Silent;
                always_absent &= answer == WorkerStopAnswer::Absent;
                if answer == WorkerStopAnswer::Stopped
                    || (answer == WorkerStopAnswer::Absent && run.taken)
                {
                    self.discharge_worker_stop(run)?;
                } else {
                    unfinished.push((run, always_absent));
                }
            }
            let patience_is_over = all_asked_at
                .get_or_insert_with(tokio::time::Instant::now)
                .elapsed()
                >= EARLIER_RUN_STOP_PATIENCE;
            if patience_is_over {
                let (over, rest): (Vec<_>, Vec<_>) = unfinished
                    .into_iter()
                    .partition(|(_, always_absent)| *always_absent);
                for (run, _) in over {
                    self.discharge_worker_stop(run)?;
                }
                unfinished = rest;
            }
            if unfinished.is_empty() {
                return Ok(None);
            }
            open = unfinished;
            if patience_is_over {
                return Ok(Some(if silent {
                    "The machine this agent works on does not answer"
                } else {
                    "The stopped turn has not ended yet on the machine this agent works on"
                }));
            }
            tokio::time::sleep(EARLIER_RUN_STOP_POLL).await;
        }
    }

    /// A completion that came with something else proves that a stopped turn is over.
    pub(super) fn note_completions_of_stopped_runs(
        &self,
        room_id: &str,
        agent_id: &str,
        home_prompt_ids: &[String],
    ) -> Result<(), DaemonError> {
        if home_prompt_ids.is_empty() {
            return Ok(());
        }
        for run in self.stops_not_over_where(|run| {
            run.room_id == room_id
                && run.agent_id == agent_id
                && home_prompt_ids.contains(&run.home_prompt_id)
        })? {
            self.discharge_worker_stop(run)?;
        }
        Ok(())
    }

    /// Whether the home ended this turn itself and its worker has not settled that yet.
    pub(super) fn owes_worker_a_stop(
        &self,
        room_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> bool {
        self.stops_not_over_where(|run| {
            run.room_id == room_id && run.agent_id == agent_id && run.home_prompt_id == prompt_id
        })
        .is_ok_and(|runs| !runs.is_empty())
    }

    /// Takes what the worker still holds of a stopped turn that no longer runs there: it would tie
    /// it to the next message. What was said is kept in the ended turn
    /// (`keep_rest_of_stopped_turn`), and the turn's completion among it settles a turn whose
    /// receipt did not say so. `next_prompt_id` is the one prompt the agent may have at home,
    /// not sent yet.
    pub(super) async fn take_rest_of_stopped_run(
        &self,
        run: &UnstoppedWorkerRun,
        asked: AskedWorker,
        next_prompt_id: Option<&str>,
    ) -> Result<WorkerStopAnswer, DaemonError> {
        let mut answer = asked.answer;
        let Some(worker_provider_run_id) = asked
            .worker_provider_run_id
            .filter(|_| matches!(answer, WorkerStopAnswer::Stopped | WorkerStopAnswer::Absent))
        else {
            return Ok(answer);
        };
        for _ in 0..COMPLETED_RECEIPT_PROJECTION_DRAIN_LIMIT {
            let _serial = self
                .owned
                .remote_prompt_projection_serial
                .lock(&run.room_id, &run.agent_id)
                .await;
            let active = self
                .owned
                .session_store
                .get_session(&run.room_id)
                .ok()
                .and_then(|session| {
                    self.owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, &run.agent_id)
                });
            if let Some(prompt) = active.filter(|prompt| Some(prompt.id()) != next_prompt_id) {
                return Ok(match prompt.durable_delivery_phase() {
                    // Not sent yet: it takes the rest itself before it goes out.
                    None | Some(DurablePromptDeliveryPhase::Accepted) => WorkerStopAnswer::Unknown,
                    // What the worker holds by now may be its own.
                    Some(_) => answer,
                });
            }
            let request = RelayPeerRequest::DrainLeasedRuntimeProjection {
                leased_agent_id: run.binding.leased_agent_id.clone(),
                provider_run_id: worker_provider_run_id.clone(),
                pump_output: true,
                acknowledged_projection_sequence: self
                    .remote_projection_acknowledgement(&run.binding)?,
            };
            match self
                .peer_request_to_worker(run.binding.clone(), request)
                .await
            {
                Ok(Ok(RelayPeerResponse::LeasedRuntimeProjectionDrained {
                    event: Some(event),
                    projection_sequence,
                })) => {
                    let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                        provider_run,
                        output_chunks,
                        notices,
                        prompts,
                        completions,
                        ..
                    } = event;
                    let projected_run_id = crate::provider::projected_leased_provider_run_id(
                        &run.binding.leased_agent_id,
                        &worker_provider_run_id,
                    );
                    if provider_run
                        .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Ended)
                    {
                        self.end_lost_leased_provider_run(&run.room_id, &projected_run_id)?;
                    }
                    // A worker that keeps the run answers with its state when nothing is left.
                    let nothing_left =
                        output_chunks.is_empty() && notices.is_empty() && prompts.is_empty();
                    self.keep_rest_of_stopped_turn(
                        run,
                        &projected_run_id,
                        projection_sequence,
                        output_chunks,
                        notices,
                    )
                    .await?;
                    if completions.iter().any(|completion| {
                        completion.home_prompt_id.as_deref() == Some(&run.home_prompt_id)
                    }) {
                        // Kept before it is acknowledged, for the case that the next answer is lost.
                        self.discharge_worker_stop(run.clone())?;
                        answer = WorkerStopAnswer::Stopped;
                    }
                    if let Some(sequence) = projection_sequence {
                        self.acknowledge_remote_projection(&run.binding, sequence)?;
                    }
                    if nothing_left {
                        return Ok(answer);
                    }
                }
                Ok(Ok(RelayPeerResponse::LeasedRuntimeProjectionDrained {
                    event: None, ..
                })) => return Ok(answer),
                other => {
                    return Ok(match worker_did_not_settle(&other) {
                        WorkerStopAnswer::Silent => WorkerStopAnswer::Silent,
                        // It holds nothing of that run any more.
                        _ => answer,
                    });
                }
            }
        }
        // It keeps producing: not over.
        Ok(WorkerStopAnswer::Unknown)
    }
}

/// The worker's answer, with the run its receipt or the home names for the prompt.
pub(super) struct AskedWorker {
    pub answer: WorkerStopAnswer,
    pub worker_provider_run_id: Option<String>,
}

/// What a worker says about a run the home told it to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkerStopAnswer {
    /// It no longer runs, or never did.
    Stopped,
    /// The worker took the stop and is ending the run.
    Stopping,
    /// It runs no such turn now, and its receipt does not say that the turn is over: ended there
    /// and not reported, or not restored yet after its program was replaced.
    Absent,
    /// It is not connected, or no answer came in time.
    Silent,
    /// It answers, and its answer does not settle it.
    Unknown,
}
