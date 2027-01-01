// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A name being placed belongs to an outstanding command, not to an agent in the Room.
//! Its wait ends on every exit from the queue, including refusal and cancellation.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::error::DaemonError;
use crate::local::LocalDaemonRequest;

#[derive(Debug, Clone, Default)]
pub(crate) struct Placements(Arc<Mutex<HashMap<String, Vec<Pending>>>>);

#[derive(Debug)]
struct Pending {
    names: Vec<String>,
    done: watch::Receiver<()>,
}

#[derive(Debug)]
pub(super) struct Placement {
    room: String,
    placements: Placements,
    done: watch::Sender<()>,
}

impl Placements {
    pub(super) fn begin(
        &self,
        room: &str,
        request: &LocalDaemonRequest,
        queue_limit: usize,
    ) -> Result<Placement, DaemonError> {
        let normalize = |s: &str| s.trim().to_lowercase();
        let names = match request {
            LocalDaemonRequest::SpawnAgent(a) => {
                a.alias.as_deref().map(normalize).into_iter().collect()
            }
            LocalDaemonRequest::SpawnAgents(batch) => batch
                .agents
                .iter()
                .filter_map(|a| a.alias.as_deref())
                .map(normalize)
                .collect(),
            _ => unreachable!("only a spawn can request placement"),
        };
        let mut rooms = self.0.lock().expect("pending placements");
        let pending = rooms.entry(room.to_owned()).or_default();
        // Keep the old bound of one running request and a queue, across all machines.
        if pending.len() > queue_limit {
            return Err(DaemonError::LocalTransport {
                operation: "enqueue session kernel command",
                message: "too many requests to start agents in this Room".into(),
            });
        }
        let (done, receiver) = watch::channel(());
        pending.push(Pending {
            names,
            done: receiver,
        });
        Ok(Placement {
            room: room.to_owned(),
            placements: self.clone(),
            done,
        })
    }

    /// Take only the waits that preceded this message. Later requests cannot extend them.
    fn preceding(&self, room: &str, names: &[String]) -> Vec<watch::Receiver<()>> {
        let rooms = self.0.lock().expect("pending placements");
        let Some(pending) = rooms.get(room) else {
            return Vec::new();
        };
        pending
            .iter()
            .filter(|p| names.iter().any(|name| p.names.contains(name)))
            .map(|p| p.done.clone())
            .collect()
    }
}

impl Drop for Placement {
    fn drop(&mut self) {
        let mut rooms = self.placements.0.lock().expect("pending placements");
        if let Some(pending) = rooms.get_mut(&self.room) {
            let receiver = self.done.subscribe();
            pending.retain(|p| !p.done.same_channel(&receiver));
            if pending.is_empty() {
                rooms.remove(&self.room);
            }
        }
    }
}

/// A borrow can outlive its caller while the worker is answering. Only the caller holds
/// the strong reference. The placement still finishes so a refused lease can be released.
#[derive(Clone, Debug)]
pub(crate) struct BorrowOrigin {
    pub focus_generation: u64,
    pub caller: std::sync::Weak<()>,
    pub turn: Option<(String, String, String)>,
}

impl crate::runtime::state::KernelRuntimeState {
    pub(crate) async fn wait_for_placements<'a>(
        &self,
        room: &str,
        names: impl IntoIterator<Item = &'a str>,
    ) {
        let names = names
            .into_iter()
            .map(|name| name.trim().trim_start_matches('@').to_lowercase())
            .collect::<Vec<_>>();
        // A batch can still roll back a visible member. Wait through publication of the Room.
        for mut done in self.placements.preceding(room, &names) {
            let _ = done.changed().await;
        }
    }

    pub(crate) fn authorize_placement(&self) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        if let Some(origin) = &self.borrow_origin {
            if origin.caller.upgrade().is_none() {
                return Err(crate::runtime::start_gate::cancelled());
            }
            if let Some((room, agent, prompt)) = &origin.turn {
                if self.owned.prompt_state_owner.is_fenced_for_deletion(agent)
                    || self
                        .running_agent_message_sender_prompt(room, agent)?
                        .as_ref()
                        != Some(prompt)
                {
                    return Err(crate::runtime::start_gate::cancelled());
                }
            }
        }
        Ok(())
    }
}
