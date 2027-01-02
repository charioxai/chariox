//! Row 868: what the start of an agent's turn ends of its waits, whoever started the turn.
//!
//! - A declared wait (`chariox.events.timer` with `declare`) or a kernel-armed stated-wait
//!   backstop timer (`kernel_origin: "stated_wait_backstop"`) covers the idle interval after an
//!   earlier turn. Any next turn means the agent is working again: the wait is over, so the timer
//!   is settled immediately instead of keeping the agent showing as waiting until it fires.
//! - A command below a provider that reports its own background tasks (Claude) is the provider's
//!   to wake for. When the provider starts the agent's turn itself after such a command ended, the
//!   kernel's wake for it is settled unseen, so the agent never gets a second turn for one end.
use super::adopted_process_wake::{self as adopted, identity, AdoptedProcessDriver};
use super::wake_driver::WakeDriver as _;
use super::*;
use crate::durable_state::agent_lifecycle::{AgentWake, Operation};

/// A wait the agent declared on something the kernel cannot see.
pub fn is_declared(wake: &AgentWake) -> bool {
    wake.kind == "timer" && wake.detail["declared"] == true
}

/// A command the provider reports itself that has ended.
fn provider_reported_end(wake: &AgentWake) -> bool {
    wake.kind == adopted::KIND
        && AdoptedProcessDriver::detail(wake).is_ok_and(|detail| {
            detail.provider_wakes && !identity::running(detail.pid, detail.start_ticks)
        })
}

impl KernelRuntimeState {
    /// A turn of `agent` started; `prompt` is the turn's own prompt when the kernel started it
    /// (a wait that turn declares is its own), `None` when the provider started it itself.
    pub fn end_waits_at_turn_start(&self, room: &str, agent: &str, prompt: Option<&str>) {
        let store = &self.owned.durable_state_store;
        let Ok(wakes) = store.agent_live_wakes_for_agent(room, agent) else {
            return;
        };
        let of_this_turn = |wake: &AgentWake| {
            prompt.is_some_and(|prompt| {
                store
                    .agent_task(&wake.task_id)
                    .ok()
                    .flatten()
                    .is_some_and(|task| task.prompt_id == prompt)
            })
        };
        self.end_waits(room, &wakes, |wake| {
            ((is_declared(wake) || super::stranded_agent::is_kernel_backstop(wake))
                && !of_this_turn(wake))
                || (prompt.is_none() && provider_reported_end(wake))
        });
    }

    /// A turn the provider started itself goes on. The waits before it ended when it began, and
    /// a wait it declared since is its own; a command the provider reports itself may end during
    /// the turn, and the provider reports that end in it.
    pub fn end_provider_reported_waits(&self, room: &str, agent: &str) {
        let Ok(wakes) = self
            .owned
            .durable_state_store
            .agent_live_wakes_for_agent(room, agent)
        else {
            return;
        };
        self.end_waits(room, &wakes, provider_reported_end);
    }

    fn end_waits(&self, room: &str, wakes: &[AgentWake], ends: impl Fn(&AgentWake) -> bool) {
        let store = &self.owned.durable_state_store;
        let mut ended = false;
        for wake in wakes.iter().filter(|wake| {
            matches!(wake.state.as_str(), "scheduled" | "starting" | "running") && ends(wake)
        }) {
            // The sweep must see a settled ledger entry before the watch disappears.
            match store.agent_lifecycle(Operation::SettleSupersededWake {
                id: wake.id.clone(),
            }) {
                Ok(_) => {
                    if wake.kind == adopted::KIND {
                        if let Some(driver) = self.adopted_process_wake_driver.as_ref() {
                            let _ = driver.cancel(wake);
                        }
                    }
                    if wake.kind == "timer" {
                        if let Ok(Some(owner_task)) = store.agent_task(&wake.task_id) {
                            if owner_task.state
                                == crate::durable_state::agent_lifecycle::ExecutionState::Done
                                && owner_task.wait.is_none()
                                && !self.owned.has_live_detached_timers(&owner_task)
                            {
                                self.owned.record_wait_ended(&owner_task, "message");
                            }
                        }
                    }
                    ended = true;
                }
                Err(error) => tracing::warn!(%error, wake = %wake.id,
                    "row 868: a wait the new turn ended could not be settled"),
            }
        }
        if ended {
            self.refresh_wake_projection(room);
        }
    }
}
