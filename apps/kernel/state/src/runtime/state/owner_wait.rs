// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A tool that needs a person's answer on a card never holds the provider's tool call past the
//! provider's own timeout. The call waits at most `IN_CALL` (60 s); then it returns `waiting_for_owner`
//! with the card still open, and the answer reaches the asking agent as an event of an
//! `owner_wait` wake, like any other source the agent can keep working beside or yield on.
//! A card the kernel withdraws on its own timeout is `timed_out`, never a denial.
use super::wake_driver::{Cancel, Liveness, Recovery, WakeDriver};
use super::*;
use crate::durable_state::agent_lifecycle::AgentWake;

pub const KIND: &str = "owner_wait";
/// The one window a tool call waits for the owner, the same as enrollment's: past it the call
/// returns and the answer arrives as an event.
pub fn in_call() -> Duration {
    super::kernel_enrollment::answer_window()
}
/// The error code a tool turns into its `waiting_for_owner` result.
pub const WAITING_FOR_OWNER: &str = "waiting_for_owner";

/// How the person's card ended.
#[derive(Debug)]
pub enum OwnerAnswer {
    Chose(String),
    /// The card closed without a decision: `why` says how, `expired` that nobody answered in time.
    Unanswered {
        why: String,
        expired: bool,
    },
}

/// What the answer did, as the asking agent reads it.
pub struct OwnerOutcome {
    pub status: &'static str,
    pub message: String,
}

pub struct OwnerWait {
    pub room: String,
    /// The asking agent; without a running turn the answer is read by asking again.
    pub agent: Option<String>,
    pub card_id: String,
    /// Names the wait in the agent's wake list, for example "Machine acquisition".
    pub label: String,
    pub lifetime: Duration,
    /// `None` waits for the whole card: for callers no provider tool call bounds.
    pub in_call: Option<Duration>,
}

pub enum Waited {
    Ended(OwnerOutcome),
    /// The card is still open; the message tells the agent where the answer arrives.
    Waiting(String),
}

impl KernelRuntimeState {
    /// Waits for `receiver` (the card `wait.card_id`) and applies the answer with `settle`, in this
    /// call or, once `wait.in_call` has passed or the call was dropped, in the background (row 1216:
    /// the card outlives the call).
    pub async fn wait_for_owner(
        &self,
        wait: OwnerWait,
        receiver: tokio::sync::oneshot::Receiver<PendingInteractionResolution>,
        settle: impl FnOnce(&KernelRuntimeState, OwnerAnswer) -> OwnerOutcome + Send + 'static,
    ) -> Result<Waited, DaemonError> {
        let asked = std::time::Instant::now();
        let card = self.card_call(
            &wait.room,
            wait.agent.as_deref(),
            &wait.card_id,
            &wait.label,
            receiver,
            None,
        );
        let state = self.clone();
        let (room, card_id) = (wait.room.clone(), wait.card_id.clone());
        let lifetime = wait.lifetime;
        tokio::spawn(async move {
            tokio::time::sleep(lifetime).await;
            let _ = state.timeout_runtime_interaction(&room, &card_id).await;
        });
        // The answer is settled once: in this call, or in the background when the call was
        // dropped or its window passed.
        let settle = Arc::new(std::sync::Mutex::new(Some(settle)));
        let later = Arc::clone(&settle);
        let answered_card = wait.card_id.clone();
        let mut card = card.after_call(Box::new(move |state, resolution| {
            Box::pin(async move {
                let settle = later.lock().ok()?.take()?;
                let answer = match answer(resolution, asked) {
                    // A card that ended while the kernel was stopping was not decided: it is the
                    // stop. The next kernel ends this wake as lost and tells the agent.
                    OwnerAnswer::Unanswered { .. }
                        if state
                            .owned
                            .kernel_stopping
                            .load(std::sync::atomic::Ordering::SeqCst) =>
                    {
                        return None;
                    }
                    other => other,
                };
                let outcome = settle(&state, answer);
                Some(serde_json::json!({
                    "interaction_id": answered_card,
                    "status": outcome.status,
                    "message": outcome.message,
                }))
            })
        }));
        let in_call = wait.in_call.filter(|in_call| *in_call < wait.lifetime);
        let answered = match in_call {
            Some(in_call) => tokio::time::timeout(in_call, card.answer()).await.ok(),
            // No provider tool call bounds this caller: it waits for the whole card.
            None => Some(card.answer().await),
        };
        if let Some(resolution) = answered {
            let settle = settle
                .lock()
                .ok()
                .and_then(|mut settle| settle.take())
                .ok_or_else(|| {
                    crate::durable_state::agent_lifecycle::error(
                        "the owner's answer was already settled",
                    )
                })?;
            return Ok(Waited::Ended(settle(self, answer(resolution, asked))));
        }
        let message = waiting_message(&wait.card_id, &wait.room, card.registration().as_deref());
        card.release();
        Ok(Waited::Waiting(message))
    }

    /// The waiting message for a live card already open for `operation_id`, so asking again raises
    /// no second one. Expired cards are reclaimed first so a retry after timeout raises a fresh card.
    pub fn open_owner_wait(&self, room: &str, operation_id: &str) -> Option<String> {
        self.owned.reclaim_expired_kernel_decisions();
        let card_id = self
            .owned
            .open_kernel_operation_card_id(room, operation_id)?;
        let registration = self
            .owned
            .durable_state_store
            .agent_wakes(Some(room), None)
            .ok()?
            .into_iter()
            .find(|wake| {
                wake.kind == KIND
                    && matches!(wake.state.as_str(), "starting" | "running")
                    && wake.detail["interaction_id"] == card_id
            })
            .map(|wake| wake.registration_id);
        Some(waiting_message(&card_id, room, registration.as_deref()))
    }
}

impl KernelRuntimeState {
    pub fn register_owner_wait_driver(&mut self) {
        let driver = Arc::new(OwnerWaitDriver {
            owned: self.owned.clone(),
        });
        let source: Arc<dyn WakeDriver> = driver.clone();
        self.owned
            .agent_wakes
            .drivers
            .register_weak(Arc::downgrade(&source));
        self.owner_wait_driver = Some(driver);
    }

    /// The card of an `owner_wait` that a restart ended answers nothing any more: it leaves every
    /// client instead of staying as a card whose buttons do nothing.
    pub fn withdraw_owner_wait_card(&self, wake: &AgentWake) {
        if wake.kind != KIND {
            return;
        }
        if let Some(card) = wake.detail["interaction_id"].as_str() {
            if let Err(error) = self.owned.timeout_runtime_interaction(&wake.room_id, card) {
                tracing::warn!(wake_id = %wake.id, %error, "restarted owner card could not be withdrawn");
            }
            self.owned.person_inbox_changes.record_change();
        }
    }
}

fn answer(
    resolution: Result<PendingInteractionResolution, tokio::sync::oneshot::error::RecvError>,
    asked: std::time::Instant,
) -> OwnerAnswer {
    // Only an answer is the owner's decision; every other end says what closed the card.
    match resolution {
        Ok(resolution) if resolution.status == "answered" => {
            OwnerAnswer::Chose(resolution.choice_id.unwrap_or_default())
        }
        Ok(resolution) => {
            let expired = resolution.is_timed_out();
            OwnerAnswer::Unanswered {
                why: if expired {
                    format!("nobody answered it within {} s", asked.elapsed().as_secs())
                } else {
                    match resolution.reply {
                        Some(reason) => format!("it could not be answered: {reason}"),
                        None => {
                            format!("nobody answered it within {} s", asked.elapsed().as_secs())
                        }
                    }
                },
                expired,
            }
        }
        Err(_) => OwnerAnswer::Unanswered {
            why: format!(
                "the kernel withdrew it after {} s, before anyone answered",
                asked.elapsed().as_secs()
            ),
            expired: false,
        },
    }
}

fn waiting_message(card_id: &str, room: &str, registration: Option<&str>) -> String {
    match registration {
        Some(registration) => format!(
            "Waiting for the owner to answer card {card_id} in the Room. Keep working: the answer arrives in your inbox (registration {registration}); yield on it when you need it."
        ),
        None if room.is_empty() => format!(
            "Waiting for the owner to approve this machine (card {card_id}). Ask again with the same request once the owner has answered."
        ),
        None => format!(
            "Waiting for the owner to answer card {card_id} in the Room. Ask again with the same request to read the answer."
        ),
    }
}

/// The background task that reports the answer ends with the kernel: after a restart the
/// card is gone, so the wait ends and the agent asks again.
pub struct OwnerWaitDriver {
    owned: KernelRuntimeOwnedState,
}

impl WakeDriver for OwnerWaitDriver {
    fn kind(&self) -> &'static str {
        KIND
    }
    fn arm(&self, _wake: &AgentWake) -> Result<(), DaemonError> {
        Ok(())
    }
    fn cancel(&self, wake: &AgentWake) -> Result<Cancel, DaemonError> {
        if let Some(card) = wake.detail["interaction_id"].as_str() {
            self.owned
                .timeout_runtime_interaction(&wake.room_id, card)?;
            self.owned.person_inbox_changes.record_change();
        }
        Ok(Cancel::Done)
    }
    fn recover(&self, _wake: &AgentWake) -> Recovery {
        Recovery::Lost(
            "the owner's card was withdrawn by the restart and nothing was decided; call the tool again with the same request_id to raise it again".into(),
        )
    }
    fn liveness(&self, _wake: &AgentWake) -> Liveness {
        Liveness::Live
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_sweep_timeout_sets_expired_true_in_owner_wait() {
        let resolution = PendingInteractionResolution {
            status: "timed_out",
            choice_id: None,
            reply: None,
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        match answer(Ok(resolution), std::time::Instant::now()) {
            OwnerAnswer::Unanswered { expired, .. } => assert!(expired),
            other => panic!("expected Unanswered {{ expired: true }}, got {other:?}"),
        }
    }

    #[test]
    fn unavailable_resolution_with_reason_stays_not_expired() {
        let resolution = PendingInteractionResolution {
            status: "unavailable",
            choice_id: None,
            reply: Some("card replaced".into()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        match answer(Ok(resolution), std::time::Instant::now()) {
            OwnerAnswer::Unanswered { expired, why } => {
                assert!(!expired);
                assert!(why.contains("card replaced"), "{why}");
            }
            other => panic!("expected Unanswered {{ expired: false }}, got {other:?}"),
        }
    }

    #[test]
    fn kernel_sweep_timeout_with_default_reply_still_sets_expired_true() {
        let resolution = PendingInteractionResolution {
            status: "timed_out",
            choice_id: Some("deny".into()),
            reply: Some("deny".into()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        match answer(Ok(resolution), std::time::Instant::now()) {
            OwnerAnswer::Unanswered { expired, why } => {
                assert!(expired);
                assert!(why.contains("nobody answered"), "{why}");
            }
            other => panic!("expected Unanswered {{ expired: true }}, got {other:?}"),
        }
    }
}
