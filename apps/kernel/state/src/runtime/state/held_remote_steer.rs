// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-09 / MP-10 / MP-11: a message sent into a running turn on another machine is held
//! while nobody knows whether it arrived. The hold ends with the turn it was sent into.
use super::KernelRuntimeState;
use crate::durable_state::agent_lifecycle::ExecutionState;
use crate::error::DaemonError;
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

/// How long the other machine may still answer once the turn is over. After that the message
/// counts as maybe sent.
pub const ANSWER_LIMIT_AFTER_TURN: Duration = Duration::from_secs(10);

const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// The pause between questions once the turn is over.
const PAUSE_AFTER_TURN: Duration = Duration::from_millis(500);
/// How soon the end of the turn is seen. Each look reads memory only.
const TURN_LOOK: Duration = Duration::from_millis(200);

/// How long the start of what waits is tried again after a hold ended.
const START_LIMIT: Duration = Duration::from_secs(10);

/// Asks for the exact receipt of a held message with `ask` until it settles, `Ok(true)`. Returns
/// `false` when the turn is over and no exact answer came within the limit. A question that is
/// dropped half way is safe: the other machine keys its answer by the message.
pub async fn ask_until_settled<Ask, Asked>(
    what: &'static str,
    ids: serde_json::Value,
    turn_runs: impl Fn() -> bool,
    ask: Ask,
) -> bool
where
    Ask: Fn() -> Asked,
    Asked: Future<Output = Result<bool, DaemonError>>,
{
    let turn_end = async {
        while turn_runs() {
            tokio::time::sleep(TURN_LOOK).await;
        }
    };
    let mut log = HoldLog::new(what, ids);
    let settled_in_turn = async {
        let mut pause = FIRST_PAUSE;
        loop {
            match ask().await {
                Ok(true) => return,
                outcome => log.held(outcome.err()),
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    };
    tokio::select! {
        biased;
        () = turn_end => {}
        () = settled_in_turn => return true,
    }
    let over = Instant::now();
    let answered = tokio::time::timeout(ANSWER_LIMIT_AFTER_TURN, async {
        loop {
            match ask().await {
                Ok(true) => return,
                outcome => log.held(outcome.err()),
            }
            tokio::time::sleep(PAUSE_AFTER_TURN).await;
        }
    })
    .await
    .is_ok();
    log.ended(answered, over.elapsed());
    answered
}

impl KernelRuntimeState {
    /// The hold of a message ended, and the end of its turn may still be being written: a start
    /// in that moment is refused without a word, and nothing else starts what waits. So it is
    /// tried until a turn runs, nothing waits, or something else holds the queue on purpose.
    pub fn start_what_waits_after_hold(&self, session_id: &str, agent_id: &str) {
        let state = self.clone();
        let (session_id, agent_id) = (session_id.to_string(), agent_id.to_string());
        tokio::spawn(async move {
            let mut limit = Instant::now() + START_LIMIT;
            loop {
                let waits = match state.waits_with_nothing_running(&session_id, &agent_id) {
                    Ok(Waits::Nothing) => return,
                    Ok(Waits::ForTheEnding) => {
                        // Written until it succeeds, so this wait ends too.
                        limit = Instant::now() + START_LIMIT;
                        Ok(())
                    }
                    Ok(Waits::ForAStart) => {
                        state.resume_idle_agent_trigger_queue(&session_id, &agent_id)
                    }
                    Err(error) => Err(error),
                };
                if Instant::now() >= limit {
                    crate::logging::warn_with_fields(
                        "daemon.held_remote_steer",
                        "a waiting message did not start after the hold before it ended",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                            "error": waits.err().map(|error| {
                                crate::secret_redaction::redact_secrets(&error.to_string())
                                    .into_owned()
                            }),
                        }),
                    );
                    return;
                }
                tokio::time::sleep(TURN_LOOK).await;
            }
        });
    }

    fn waits_with_nothing_running(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Waits, DaemonError> {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return Ok(Waits::Nothing);
        };
        let (active, queued) = self
            .owned
            .prompt_state_owner
            .state_parts(&session, agent_id);
        // A front that is held itself has its own hold to end.
        if active.is_some()
            || queued
                .front()
                .is_none_or(crate::session::PromptQueueItem::remote_steer_reserved)
        {
            return Ok(Waits::Nothing);
        }
        if self
            .owned
            .agent_has_pending_remote_prompt_settlement(session_id, agent_id)?
        {
            return Ok(Waits::ForTheEnding);
        }
        // The person's answer on the card of a failed turn lets the queue go on.
        if self
            .owned
            .agent_has_open_blocked_task(session_id, agent_id)?
        {
            return Ok(Waits::Nothing);
        }
        Ok(Waits::ForAStart)
    }

    /// A steered message ends its task with the turn it was sent into. When the hold outlived
    /// that turn, the turn's end did not see the message, so its task ends here.
    pub async fn end_task_of_late_steer(&self, session_id: &str, agent_id: &str, prompt_id: &str) {
        let store = &self.owned.durable_state_store;
        let ended = async {
            let Some(task) = store
                .steered_into_task(session_id, prompt_id)?
                .map(|task| store.agent_task(&task))
                .transpose()?
                .flatten()
                .filter(|task| task.state != ExecutionState::Working)
            else {
                return Ok(());
            };
            self.settle_prompts_steered_into(&task, None).await
        };
        if let Err(error) = ended.await {
            let error: DaemonError = error;
            crate::logging::warn_with_fields(
                "daemon.held_remote_steer",
                "the task of a message whose hold ended after its turn stays for the sweep",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": prompt_id,
                    "error": crate::secret_redaction::redact_secrets(&error.to_string()),
                }),
            );
        }
    }
}

enum Waits {
    /// Something runs, nothing waits, or the queue is held on purpose.
    Nothing,
    /// The end of the last turn is not written yet.
    ForTheEnding,
    ForAStart,
}

/// One line for each new reason, not one for each question.
struct HoldLog {
    what: &'static str,
    ids: serde_json::Value,
    last: Option<String>,
}

impl HoldLog {
    fn new(what: &'static str, ids: serde_json::Value) -> Self {
        Self {
            what,
            ids,
            last: None,
        }
    }

    fn held(&mut self, error: Option<DaemonError>) {
        let reason = error.map_or_else(
            || "the other machine is still delivering it".to_string(),
            |error| crate::secret_redaction::redact_secrets(&error.to_string()).into_owned(),
        );
        if self.last.as_ref() == Some(&reason) {
            return;
        }
        crate::logging::warn_with_fields(
            "daemon.held_remote_steer",
            "a message stays held until the other machine says what became of it",
            serde_json::json!({"what": self.what, "ids": self.ids, "reason": reason}),
        );
        self.last = Some(reason);
    }

    fn ended(&self, answered: bool, after_turn: Duration) {
        crate::logging::info_with_fields(
            "daemon.held_remote_steer",
            "the hold of a message ended with its turn",
            serde_json::json!({
                "what": self.what,
                "ids": self.ids,
                "exact_answer": answered,
                "after_turn_ms": u64::try_from(after_turn.as_millis()).unwrap_or(u64::MAX),
            }),
        );
    }
}
