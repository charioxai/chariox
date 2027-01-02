// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2776: an outside agent that the owner accepted acts for the owner, until the owner takes the
//! acceptance back. What stays with the owner in person is in `policy::restricted_request`.
use super::policy::open_to_accepted_outside_agents;
use super::*;
use crate::runtime::command::{ForwardedAgent, KernelCommand};
use crate::runtime::kernel_access::{AccessState, RunningForOutside};
use crate::runtime::state::owner_consent::OwnerConsent;

/// Work that one grant may have running; the oldest is long over when this many came after it.
const MAX_RUNNING_FOR_ONE_GRANT: usize = 64;

impl KernelRuntimeState {
    /// Asked anew for every request, so it ends with the acceptance.
    pub fn is_accepted_outside_agent(&self, caller: &KernelCommand) -> bool {
        self.owner_consent(caller) == OwnerConsent::AcceptedOutsideAgent
    }

    pub fn is_accepted_grant(&self, grant_id: &str) -> bool {
        self.consent_of_access_grant(grant_id) == OwnerConsent::AcceptedOutsideAgent
    }

    /// Whether `caller` is an outside agent that does `request`, otherwise the person's own, for the
    /// owner who accepted it.
    pub fn accepted_outside_agent_may(
        &self,
        caller: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> bool {
        open_to_accepted_outside_agents(request) && self.is_accepted_outside_agent(caller)
    }

    /// Ends `work` together with the acceptance of the outside agent that began it; at once when the
    /// acceptance ended meanwhile. Work of anyone else goes on.
    pub async fn end_with_acceptance(
        &self,
        caller: &KernelCommand,
        work: RunningForOutside,
    ) -> Result<(), DaemonError> {
        let Some(grant_id) = outside_grant_of(caller) else {
            return Ok(());
        };
        {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            if is_live(&state, &grant_id) {
                let running = state.running_for_outside.entry(grant_id).or_default();
                if running.len() == MAX_RUNNING_FOR_ONE_GRANT {
                    running.remove(0);
                }
                running.push(work);
                return Ok(());
            }
        }
        self.end_running_for_outside(work).await;
        Err(error("grant revoked or expired"))
    }

    /// The grant ended: what it has running ends with it, and so does what waits in
    /// `acceptance_ended`.
    pub fn end_work_of_grant(&self, grant_id: &str) {
        let running = {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            state.grant_ended.notify_waiters();
            state.running_for_outside.remove(grant_id)
        }
        .unwrap_or_default();
        self.end_all_running_for_outside(running);
    }

    /// A machine that falls silent has not said that the acceptance ended, and nobody can ask it:
    /// nothing new is accepted, and only what `goes_on_in_silence` stays. The agent is still known
    /// here for a while, so that its machine's next word counts and the owner can take the
    /// acceptance back here.
    pub fn sweep_silent_machines(&self, now: Instant) {
        let silent = {
            let state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            state
                .remote_requesters
                .iter()
                .filter(|(_, remote)| !remote.live(now))
                .map(|(requester, _)| {
                    let running = state.running_for_outside.get(requester);
                    (requester.clone(), running.cloned().unwrap_or_default())
                })
                .collect::<Vec<_>>()
        };
        for (requester, running) in silent {
            let (stays, ends) = running
                .into_iter()
                .partition::<Vec<_>, _>(|work| self.goes_on_in_silence(work));
            {
                let mut state = self
                    .owned
                    .kernel_access
                    .lock()
                    .expect("access state poisoned");
                let Some(remote) = state
                    .remote_requesters
                    .get_mut(&requester)
                    .filter(|remote| !remote.live(now))
                else {
                    continue;
                };
                let fell_silent = !std::mem::replace(&mut remote.silent, true);
                let known = !stays.is_empty() || remote.known_in_silence(now);
                if !known {
                    let forgotten = state.remote_requesters.remove(&requester);
                    if forgotten.is_some_and(|remote| remote.accepted) {
                        self.record_forgotten(&requester);
                    }
                }
                if stays.is_empty() {
                    state.running_for_outside.remove(&requester);
                } else {
                    state.running_for_outside.insert(requester, stays);
                }
                // Once: whoever waits for this looks again and sweeps again.
                if fell_silent {
                    state.grant_ended.notify_waiters();
                }
            }
            self.end_all_running_for_outside(ends);
        }
    }

    /// The phone's own call agent leads its call without the silent machine, and somebody is on the
    /// line. Everything else needs that machine or keeps a microphone open for it.
    fn goes_on_in_silence(&self, work: &RunningForOutside) -> bool {
        matches!(work, RunningForOutside::Call { call_id } if self.call_agent_has(call_id))
    }

    fn end_all_running_for_outside(&self, running: Vec<RunningForOutside>) {
        if running.is_empty() {
            return;
        }
        let state = self.as_kernel();
        tokio::spawn(async move {
            for work in running {
                state.end_running_for_outside(work).await;
            }
        });
    }

    /// Work that is over already has nothing to end.
    async fn end_running_for_outside(&self, work: RunningForOutside) {
        match work {
            RunningForOutside::Conversation {
                owner,
                conversation_id,
            } => {
                let _ = self
                    .voice_conversations()
                    .end(
                        &owner,
                        &conversation_id,
                        "The agent that started this may no longer use this computer.",
                    )
                    .await;
            }
            RunningForOutside::CallAudio { call_id, stream_id } => {
                self.return_call_audio_to_phone(&call_id, &stream_id).await;
            }
            RunningForOutside::Call { call_id } => self.end_outside_agent_call(&call_id).await,
            RunningForOutside::LocationTracking { began_ms } => {
                self.device_services()
                    .stop_tracking_that_began(began_ms)
                    .await;
            }
        }
    }

    /// Resolves once the acceptance of the outside agent behind `caller` has ended; never for anyone
    /// else.
    pub async fn acceptance_ended(&self, caller: &KernelCommand) {
        let Some(grant_id) = outside_grant_of(caller) else {
            return std::future::pending().await;
        };
        let ended = self.kernel_access_ended_notify();
        loop {
            let notified = ended.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let live = is_live(
                &self
                    .owned
                    .kernel_access
                    .lock()
                    .expect("access state poisoned"),
                &grant_id,
            );
            if !live {
                return;
            }
            notified.await;
        }
    }
}

/// Under `id` a grant of this kernel, or the word another kernel keeps giving about one of its own.
fn is_live(state: &AccessState, id: &str) -> bool {
    state.grants.contains_key(id)
        || state
            .remote_requesters
            .get(id)
            .is_some_and(|remote| remote.live(Instant::now()))
}

/// What the acceptance of the outside agent behind `caller` is kept under here (`is_live`).
fn outside_grant_of(caller: &KernelCommand) -> Option<String> {
    match &caller.forwarded_for_agent {
        Some(ForwardedAgent::OutsideChariox {
            requester,
            owners_consent: Some(true),
        }) => Some(requester.clone()),
        Some(_) => None,
        None => (caller.caller.connection_class == Some(KernelConnectionClass::ExternalAgent))
            .then(|| caller.external_grant_id())
            .flatten()
            .filter(|id| !id.starts_with("sudo:")),
    }
}
