// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2776: the owner takes the acceptance of an outside agent back on a machine other than the one
//! that gave it. It ends here at once and stays refused here, whatever that machine still says;
//! `kernel_gateway::taken_back` tells the others. So that the owner finds the agent also after a
//! restart, this kernel records which ones it knows.
use super::*;
use crate::durable_state::DurableKernelStateStore;
use crate::runtime::kernel_access::{AgentOfAnotherMachine, RemoteRequester, TakenBack};
use std::collections::BTreeMap;
use std::time::Instant;

const EVENT: &str = "kernel_access.taken_back";
const TAKEN_BACK: &str = "taken_back";
const PASSED_ON: &str = "passed_on";

const KNOWN_EVENT: &str = "kernel_access.agent_of_other_machine";
const KNOWN: &str = "known";
const FORGOTTEN: &str = "forgotten";

impl KernelRuntimeState {
    /// The outside agents that the owner accepted on another machine and that did something here,
    /// unless that machine said that the acceptance ended.
    pub fn list_agents_of_other_machines(&self, owner: &str) -> Vec<KernelAccessGrant> {
        if !self.is_gateway_owner(owner) {
            return Vec::new();
        }
        self.sweep_kernel_access();
        self.accepted_on_other_machines(|requester, remote| KernelAccessGrant {
            covered: Vec::new(),
            covered_jobs: Vec::new(),
            grant_id: requester.into(),
            owner_user_id: owner.into(),
            holder_pid: 0,
            holder_executable: format!("{} on {}", remote.harness, remote.origin_name),
            holder_harness: None,
            term: KernelAccessTerm::UntilHolderExits,
            expires_at_ms: None,
            durable_identity_id: None,
        })
    }

    /// Takes back the one that `id` names, or all of them, and returns those that were not taken
    /// back before. They have ended here also when the result is an error: then a restart of this
    /// kernel may forget it.
    pub fn take_back_from_other_machines(
        &self,
        owner: &str,
        id: Option<&str>,
    ) -> (Vec<AgentOfAnotherMachine>, Result<(), DaemonError>) {
        if !self.is_gateway_owner(owner) {
            return (Vec::new(), Ok(()));
        }
        let ids = id.map_or_else(
            || self.accepted_on_other_machines(|requester, _| requester.to_owned()),
            |id| vec![id.to_owned()],
        );
        let mut new = Vec::new();
        let mut stored = Ok(());
        for agent in ids.iter().filter_map(|id| AgentOfAnotherMachine::named(id)) {
            let requester = agent.requester();
            let known = {
                let mut state = self
                    .owned
                    .kernel_access
                    .lock()
                    .expect("access state poisoned");
                state.remote_requesters.remove(&requester);
                let known = state.taken_back.contains_key(&requester);
                state.taken_back.entry(requester.clone()).or_default();
                known
            };
            self.sweep_sudo();
            self.end_work_of_grant(&requester);
            stored = stored.and(self.record_taken_back(&requester, TAKEN_BACK));
            if !known {
                new.push(agent);
            }
        }
        (new, stored)
    }

    /// Its own machine may still say that it is accepted. Only that machine's own word about the
    /// grant is heard.
    pub(super) fn refuse_taken_back(
        &self,
        on_behalf_of: &OnBehalfOf,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        let state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        if !state.taken_back.contains_key(&on_behalf_of.requester()) {
            return Ok(());
        }
        state.taken_back_spoke.notify_waiters();
        if is_word_about_the_grant(on_behalf_of, request) {
            return Ok(());
        }
        Err(Refusal::EndedRevoked.error())
    }

    pub fn taken_back_spoke(&self) -> std::sync::Arc<tokio::sync::Notify> {
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .taken_back_spoke
            .clone()
    }

    /// Those whose own machine does not know it yet.
    pub fn taken_back_to_pass_on(&self) -> Vec<AgentOfAnotherMachine> {
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .taken_back
            .iter()
            .filter(|(_, taken)| !taken.passed_on)
            .filter_map(|(id, _)| AgentOfAnotherMachine::named(id))
            .collect()
    }

    pub fn taken_back_is_passed_on(
        &self,
        agent: &AgentOfAnotherMachine,
    ) -> Result<(), DaemonError> {
        let requester = agent.requester();
        if let Some(taken) = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .taken_back
            .get_mut(&requester)
        {
            taken.passed_on = true;
        }
        self.record_taken_back(&requester, PASSED_ON)
    }

    pub(in crate::runtime::state) fn record_known(
        &self,
        requester: &str,
        remote: &RemoteRequester,
    ) {
        self.record_whether_known(
            requester,
            serde_json::json!({
                "outcome": KNOWN,
                "origin_name": remote.origin_name,
                "harness": remote.harness,
            }),
        );
    }

    pub(in crate::runtime::state) fn record_forgotten(&self, requester: &str) {
        self.record_whether_known(requester, serde_json::json!({ "outcome": FORGOTTEN }));
    }

    /// The record serves only the list after a restart, so nothing else fails with it.
    fn record_whether_known(&self, requester: &str, payload: serde_json::Value) {
        if let Err(error) = self.owned.durable_state_store.append_event(
            KNOWN_EVENT,
            Some(requester.into()),
            payload,
        ) {
            crate::logging::warn_with_fields(
                "kernel_access.agent_of_other_machine",
                "after a restart the access list may be wrong about an agent of another machine",
                serde_json::json!({"agent": requester, "error": error.to_string()}),
            );
        }
    }

    fn accepted_on_other_machines<T>(&self, each: impl Fn(&str, &RemoteRequester) -> T) -> Vec<T> {
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .remote_requesters
            .iter()
            .filter(|(_, remote)| remote.accepted)
            .map(|(requester, remote)| each(requester, remote))
            .collect()
    }

    fn record_taken_back(&self, requester: &str, outcome: &str) -> Result<(), DaemonError> {
        self.owned
            .durable_state_store
            .append_event(
                EVENT,
                Some(requester.into()),
                serde_json::json!({ "outcome": outcome }),
            )
            .map(|_| ())
    }
}

/// That the grant behind `on_behalf_of` still lives, or that it ended.
pub fn is_word_about_the_grant(on_behalf_of: &OnBehalfOf, request: &LocalDaemonRequest) -> bool {
    match request {
        LocalDaemonRequest::RenewKernelSudoRequester(_) => true,
        LocalDaemonRequest::RevokeKernelAccessGrant(revoke) => {
            revoke.grant_id.as_deref() == Some(on_behalf_of.grant_id.as_str())
        }
        _ => false,
    }
}

pub(super) fn recorded(
    store: &DurableKernelStateStore,
) -> Result<BTreeMap<String, TakenBack>, DaemonError> {
    let mut recorded = BTreeMap::<String, TakenBack>::new();
    for event in store.load_events_by_kind(EVENT)? {
        let Some(requester) = event.subject_id else {
            continue;
        };
        recorded.entry(requester).or_default().passed_on |=
            event.payload["outcome"].as_str() == Some(PASSED_ON);
    }
    Ok(recorded)
}

/// The agents that were known at the last stop, without any authority until their machine speaks.
/// Their day in the list begins anew.
pub(super) fn known_before_the_stop(
    store: &DurableKernelStateStore,
    taken_back: &BTreeMap<String, TakenBack>,
) -> Result<BTreeMap<String, RemoteRequester>, DaemonError> {
    let mut known = BTreeMap::new();
    for event in store.load_events_by_kind(KNOWN_EVENT)? {
        let Some(requester) = event.subject_id else {
            continue;
        };
        let text = |field: &str| event.payload[field].as_str().map(str::to_owned);
        match (text("origin_name"), text("harness")) {
            (Some(origin_name), Some(harness)) => known.insert(
                requester,
                RemoteRequester {
                    origin_name,
                    harness,
                    lease_until: Instant::now(),
                    accepted: true,
                    silent: true,
                },
            ),
            _ => known.remove(&requester),
        };
    }
    known.retain(|requester, _| !taken_back.contains_key(requester));
    Ok(known)
}
