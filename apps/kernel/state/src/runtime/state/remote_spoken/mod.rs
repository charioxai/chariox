// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! One relay connection owns the live authority. A reconnect drops all waiters and PIN questions.
use super::KernelRuntimeState;
use crate::error::DaemonError;
use crate::transport::relay_peer::spoken::*;
use live::Live;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
mod destination;
mod guard;
mod live;
mod store;
#[cfg(test)]
mod tests;

#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
pub(super) const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, PartialEq, Eq)]
struct Binding {
    owner: String,
    phone: String,
    home: String,
}
impl Binding {
    fn new(owner: &str, phone: &str, home: &str) -> Self {
        Self {
            owner: owner.into(),
            phone: phone.into(),
            home: home.into(),
        }
    }
}

struct Waiting {
    owner: String,
    peer: String,
    kind: Kind,
    answer: oneshot::Sender<Outcome>,
}

#[derive(Default)]
struct State {
    link: Option<mpsc::Sender<SpokenEvent>>,
    pending: HashMap<String, Waiting>,
    sessions: HashMap<String, Arc<Live>>,
}

impl State {
    fn disconnect(&mut self) {
        self.link = None;
        self.pending.clear();
        for (_, live) in self.sessions.drain() {
            live.close();
        }
    }
}

#[derive(Default)]
pub struct Service {
    state: Mutex<State>,
}

pub struct Connection {
    service: Arc<Service>,
    tx: mpsc::Sender<SpokenEvent>,
}
impl Drop for Connection {
    fn drop(&mut self) {
        if let Ok(mut state) = self.service.state.lock() {
            if state
                .link
                .as_ref()
                .is_some_and(|tx| tx.same_channel(&self.tx))
            {
                state.disconnect();
            }
        }
    }
}

#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
struct Pending<'a>(&'a Service, String);
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.pending.remove(&self.1);
        }
    }
}

impl Service {
    pub fn connect(self: &Arc<Self>) -> (Connection, mpsc::Receiver<SpokenEvent>) {
        let (tx, rx) = mpsc::channel(64);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.disconnect();
        state.link = Some(tx.clone());
        (
            Connection {
                service: self.clone(),
                tx,
            },
            rx,
        )
    }

    fn session(&self, root: &str) -> Option<Arc<Live>> {
        self.state
            .lock()
            .ok()?
            .sessions
            .get(root)
            .cloned()
            .filter(|l| l.open())
    }

    fn stop(&self, root: &str) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(live) = state.sessions.remove(root) {
                live.close();
            }
        }
    }

    pub(super) fn channel(&self) -> Option<mpsc::Sender<SpokenEvent>> {
        self.state.lock().ok()?.link.clone()
    }

    #[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
    pub(super) async fn call(
        &self,
        link: &mpsc::Sender<SpokenEvent>,
        owner: &str,
        peer: &str,
        request: Operation,
    ) -> Option<Outcome> {
        let id = uuid::Uuid::new_v4().to_string();
        let _pending = Pending(self, id.clone());
        let (answer, rx) = oneshot::channel();
        {
            let mut state = self.state.lock().ok()?;
            if !state.link.as_ref()?.same_channel(link) {
                return None;
            }
            state.pending.insert(
                id.clone(),
                Waiting {
                    owner: owner.into(),
                    peer: peer.into(),
                    kind: request.kind(),
                    answer,
                },
            );
        }
        link.try_send(SpokenEvent {
            spoken_op_id: id,
            destination: peer.into(),
            body: Body::Request(request),
        })
        .ok()?;
        tokio::time::timeout(TIMEOUT, rx).await.ok()?.ok()
    }

    fn deliver(&self, id: &str, owner: &str, peer: &str, kind: Kind, result: Outcome) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state
            .pending
            .get(id)
            .is_some_and(|p| p.owner == owner && p.peer == peer && p.kind == kind)
        {
            if let Some(p) = state.pending.remove(id) {
                let _ = p.answer.send(result);
            }
        }
    }
}

impl KernelRuntimeState {
    /// Called only after relay proof and exact sender binding in the transport.
    pub async fn receive_spoken(
        &self,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
        event: SpokenEvent,
    ) {
        let Some(owner) = self.same_owner_peer_user_id(identity) else {
            return;
        };
        let home = self.owned.config_projection.snapshot().daemon_id.clone();
        let peer = &identity.subject;
        if home.is_empty()
            || home == *peer
            || home != event.destination
            || self.kernel_owner_user_id() != owner
        {
            return;
        }
        let Some(link) = self.remote_spoken.channel() else {
            return;
        };
        let id = event.spoken_op_id;
        match event.body {
            Body::Reply { kind, result } => {
                self.remote_spoken.deliver(&id, &owner, peer, kind, result)
            }
            Body::Request(operation) => {
                let kind = operation.kind();
                let who = Binding::new(&owner, peer, &home);
                let result = self.spoken_operation(&link, who, operation).await;
                let _ = link.try_send(SpokenEvent {
                    spoken_op_id: id,
                    destination: peer.clone(),
                    body: Body::Reply { kind, result },
                });
            }
        }
    }
}

fn refusal() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "remote spoken turn",
        message: "The phone could not authorize this action. Nothing was done.".into(),
    }
}
