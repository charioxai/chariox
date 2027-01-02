use super::runtime_interaction_owned_state::{InteractionRequest, KernelAccessAgentOrigin};
use super::KernelRuntimeState;
use crate::error::DaemonError;
use crate::local::KernelAccessTerm;
use crate::local::*;
use crate::runtime::kernel_access::{
    error,
    process::{self, ProcessIdentity},
    AccessState, DurableIdentityRecord, Grant, GrantClock, OwedEnd, PendingGrant, Refusal,
    DURABLE_IDENTITY_PREFIX, OWNER_SHELL_GRANT_PREFIX,
};
use crate::session::RuntimeInteraction;
use std::time::{Duration, Instant};

pub enum AccessSubmission {
    /// A standing holder: admitted without a popup.
    Granted(KernelAccessGrant),
    Pending(Box<PendingAccess>),
}

pub struct ManagedAgentOrigin {
    pub agent_id: String,
    pub agent_name: String,
    pub room_name: String,
}

impl ManagedAgentOrigin {
    pub fn as_ref(&self) -> KernelAccessAgentOrigin<'_> {
        KernelAccessAgentOrigin {
            agent_id: &self.agent_id,
            agent_name: &self.agent_name,
            room_name: &self.room_name,
        }
    }
}

/// A request recorded as pending; `decide_kernel_access` asks the owner and ends it.
pub struct PendingAccess {
    pub generation: u64,
    pub summary: KernelAccessGrant,
    pub holder: ProcessIdentity,
    pub key: (u32, u64, String),
    pub deadline_ms: u64,
    pub reason: Option<String>,
    pub agent: Option<ManagedAgentOrigin>,
    pub extend_notice_minutes: u32,
    pub durable: bool,
}

/// An owner access card that has already been audited and registered in `pending_interactions`.
pub struct OpenedAccessDecision {
    pub rx: tokio::sync::oneshot::Receiver<super::PendingInteractionResolution>,
    pub deadline: tokio::time::Instant,
}

#[cfg(any(test, feature = "test-support"))]
pub fn forced_open_access_decision_error() -> &'static std::sync::Mutex<Option<String>> {
    static FORCED: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
        std::sync::OnceLock::new();
    FORCED.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(any(test, feature = "test-support"))]
pub fn force_open_access_decision_error_for_test(message: impl Into<String>) {
    *forced_open_access_decision_error()
        .lock()
        .expect("forced access error lock") = Some(message.into());
}

#[cfg(any(test, feature = "test-support"))]
pub fn take_forced_open_access_decision_error() -> Option<String> {
    forced_open_access_decision_error()
        .lock()
        .expect("forced access error lock")
        .take()
}

pub mod holder_exit;

#[derive(Default)]
pub struct AccessDecisionContext<'a> {
    pub reason: Option<&'a str>,
    pub agent: Option<KernelAccessAgentOrigin<'a>>,
    pub durable: bool,
}

impl KernelRuntimeState {
    pub fn access_owned_by(&self, owner: &str, recorded_owner: &str) -> bool {
        // Enrollment changes the terminal identity without changing grant ownership.
        self.owned
            .acts_for_owner_in(recorded_owner, owner, recorded_owner)
    }

    pub fn audit_access(
        &self,
        grant: &KernelAccessGrant,
        outcome: &str,
        reason: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.audit_access_of_holder(grant, None, outcome, reason)
    }

    /// `holder` is recorded with a grant so that a restart can find the same
    /// process again (see `restore_kernel_access_grants`).
    pub fn audit_access_of_holder(
        &self,
        grant: &KernelAccessGrant,
        holder: Option<&ProcessIdentity>,
        outcome: &str,
        reason: Option<&str>,
    ) -> Result<(), DaemonError> {
        if outcome == "granted" {
            self.owned.durable_state_store.outside_mutate(
                crate::durable_state::agent_lifecycle::outside::Mutation::Subscribe {
                    open_decisions: vec![],
                    baseline: vec![],
                    id: grant.grant_id.clone(),
                    home: true,
                    targets: Vec::new(),
                },
            )?;
        }
        if matches!(outcome, "revoked" | "expired") {
            return self.end_grant(OwedEnd {
                grant: grant.clone(),
                covered: Vec::new(),
                covered_jobs: Vec::new(),
                outcome: outcome.to_string(),
                reason: reason.unwrap_or(outcome).to_string(),
                recorded: false,
            });
        }
        self.owned.durable_state_store.append_event(
            "kernel_access.grant",
            Some(grant.grant_id.clone()),
            serde_json::json!({ "outcome": outcome, "grant": grant, "holder": holder, "reason": reason }),
        )?;
        Ok(())
    }

    /// Records the end, then closes the grant's inbox. The end is written
    /// first: it is what a restart reads, so an inbox that cannot be closed
    /// never brings a revoked grant back. A step that fails stays owed and is
    /// tried again by the next revoke or sweep, so neither a lost revocation
    /// nor an open inbox outlives a storage failure. Covered-process ends follow
    /// the durable grant end, so an audit failure never restores authority; a
    /// restart reconstructs any missing process ends from this same stream.
    pub fn end_grant(&self, mut owed: OwedEnd) -> Result<(), DaemonError> {
        let id = owed.grant.grant_id.clone();
        job_cover::remove_job_files(&owed.covered_jobs);
        self.withdraw_secret_requests(&id);
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .owed_ends
            .retain(|known| known.grant.grant_id != id);
        let mut result = Ok(());
        if !owed.recorded {
            crate::logging::info_with_fields(
                "kernel.access",
                "kernel access grant ended",
                serde_json::json!({
                    "grant_id": id,
                    "outcome": owed.outcome,
                    "reason": owed.reason,
                }),
            );
            result = self
                .owned
                .durable_state_store
                .append_event(
                    "kernel_access.grant",
                    Some(id.clone()),
                    serde_json::json!({
                        "outcome": owed.outcome,
                        "grant": owed.grant,
                        "holder": None::<ProcessIdentity>,
                        "reason": owed.reason,
                    }),
                )
                .map(|_| ());
            owed.recorded = result.is_ok();
        }
        if result.is_ok() {
            result = self.owned.durable_state_store.outside_mutate(
                crate::durable_state::agent_lifecycle::outside::Mutation::Unsubscribe {
                    id: id.clone(),
                    targets: Vec::new(),
                    all: true,
                    reason: owed.reason.clone(),
                },
            );
        }
        if result.is_ok() {
            while let Some(process) = owed.covered.last() {
                result = self.audit_cover(&owed.grant, process, "cover_ended", Some(&owed.reason));
                if result.is_err() {
                    break;
                }
                owed.covered.pop();
            }
        }
        if result.is_ok() {
            while let Some(job) = owed.covered_jobs.last() {
                result =
                    self.audit_job_cover(&owed.grant, job, "job_cover_ended", Some(&owed.reason));
                if result.is_err() {
                    break;
                }
                owed.covered_jobs.pop();
            }
        }
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        if result.is_err() {
            state.owed_ends.push(owed);
        }
        if state.ending.remove(&id) {
            state.ending_settled.notify_waiters();
        }
        drop(state);
        result
    }

    /// Waits while a teardown that already took grant `id` away is still writing its end,
    /// so a writer holding a wait's reply finds the ending receipt that replaces it.
    pub async fn kernel_access_end_written(&self, id: &str) {
        let settled = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .ending_settled
            .clone();
        loop {
            let notified = settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned")
                .ending
                .contains(id)
            {
                return;
            }
            notified.await;
        }
    }

    /// Finishes the ends that storage refused earlier, for the grants a revoke
    /// names (all of them when it names none). Returns how many it finished.
    pub fn settle_owed_ends(
        &self,
        owner: Option<&str>,
        id: Option<&str>,
    ) -> (usize, Option<DaemonError>) {
        let owed = {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            let (matching, rest) = std::mem::take(&mut state.owed_ends)
                .into_iter()
                .partition::<Vec<_>, _>(|owed| {
                    id.is_none_or(|id| id == owed.grant.grant_id)
                        && owner.is_none_or(|owner| {
                            self.access_owned_by(owner, &owed.grant.owner_user_id)
                        })
                });
            state.owed_ends = rest;
            matching
        };
        let mut settled = 0;
        let mut first_error = None;
        for owed in owed {
            match self.end_grant(owed) {
                Ok(()) => settled += 1,
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        (settled, first_error)
    }

    pub fn revoke_kernel_access(
        &self,
        owner: Option<&str>,
        id: Option<&str>,
        reason: &str,
    ) -> Result<usize, DaemonError> {
        let revoked = self.revoke_access(owner, id, reason, false)?;
        // Another machine names the grant it knew. The agent may have been attached again since,
        // under a new grant of the same approved identity.
        let Some(ended) = id.filter(|_| revoked == 0) else {
            return Ok(revoked);
        };
        match recorded_identity_behind(&self.owned.durable_state_store, ended)? {
            Some(identity) => self.revoke_access(owner, Some(&identity), reason, false),
            None => Ok(0),
        }
    }

    /// The kernel stops. Holders waiting on events receive a shutdown
    /// reason; sudo windows and timed grants end as always, but a grant that
    /// lasts until its holder exits is kept for the next start. Returns how
    /// many grants and windows it ended or released.
    pub fn end_kernel_access_for_shutdown(&self) -> Result<usize, DaemonError> {
        let kept = {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            state.stopping = true;
            state
                .grants
                .values()
                .filter(|grant| grant.survives_restart())
                .count()
        };
        Ok(self.revoke_access(None, None, "kernel_shutdown", true)? + kept)
    }

    /// Whether the kernel has begun to stop (event waits end their poll).
    pub fn kernel_access_stopping(&self) -> bool {
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .stopping
    }

    /// Woken when a grant, sudo turn, or reach run ends so in-flight gateway waits fail fast.
    pub fn kernel_access_ended_notify(&self) -> std::sync::Arc<tokio::sync::Notify> {
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grant_ended
            .clone()
    }

    /// The start after a stop: grants that last until their holder exits come
    /// back with their id, so the holder's event inbox goes on. A holder that
    /// is gone, or whose pid was reused, ends its grant now. Approved durable
    /// identities reload so restarted holders can re-attach after a reboot.
    pub fn restore_kernel_access_grants(&self) -> Result<usize, DaemonError> {
        let durable_identities = recorded_durable_identities(&self.owned.durable_state_store)?;
        let taken_back = taken_back::recorded(&self.owned.durable_state_store)?;
        let known =
            taken_back::known_before_the_stop(&self.owned.durable_state_store, &taken_back)?;
        {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            state.durable_identities = durable_identities;
            state.taken_back = taken_back;
            state.remote_requesters = known;
        }
        let mut restored = 0;
        for recorded in recorded_access_grants(&self.owned.durable_state_store)? {
            let RecordedGrant {
                id,
                summary,
                holder,
                covered,
                adopted,
                covered_jobs,
                end,
            } = recorded;
            if let Some((outcome, reason)) = end {
                self.end_grant(OwedEnd {
                    grant: summary,
                    covered,
                    covered_jobs,
                    outcome,
                    reason,
                    recorded: true,
                })?;
                continue;
            }
            match holder.filter(|holder| !holder.gone()) {
                Some(holder) => {
                    let covered: Vec<_> = covered
                        .into_iter()
                        .filter(|process| !process.gone())
                        .collect();
                    let adopted = adopted
                        .into_iter()
                        .filter(|process| covered.contains(process))
                        .collect();
                    let (covered_jobs, missing_jobs): (Vec<_>, Vec<_>) =
                        covered_jobs.into_iter().partition(|job| job.file.is_file());
                    for missing in &missing_jobs {
                        let _ = self.audit_job_cover(
                            &summary,
                            missing,
                            "job_cover_ended",
                            Some("file_missing"),
                        );
                    }
                    self.owned
                        .kernel_access
                        .lock()
                        .expect("access state poisoned")
                        .grants
                        .insert(
                            id,
                            Grant {
                                summary,
                                holder,
                                adopted,
                                covered,
                                covered_jobs,
                                clock: None,
                            },
                        );
                    self.owned
                        .kernel_access
                        .lock()
                        .expect("access state poisoned")
                        .holder_changed
                        .notify_one();
                    restored += 1;
                }
                None => {
                    self.retire_notification_grants(Some(&summary.grant_id));
                    self.end_grant(OwedEnd {
                        grant: summary,
                        covered,
                        covered_jobs,
                        outcome: "revoked".into(),
                        reason: "process_exit".into(),
                        recorded: false,
                    })?
                }
            }
        }
        Ok(restored)
    }

    pub fn revoke_access(
        &self,
        owner: Option<&str>,
        id: Option<&str>,
        reason: &str,
        keep_for_restart: bool,
    ) -> Result<usize, DaemonError> {
        // A stop is not a revoke: the runs a hot reload hands over keep their reach.
        let reach_count = if keep_for_restart {
            0
        } else {
            self.revoke_reach_access(owner, id)
        };
        let sudo_result = self.revoke_sudo(owner, id, reason);
        let sudo_count = sudo_result.as_ref().copied().unwrap_or(0);
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        let mut revoked_durable_ids = std::collections::BTreeSet::new();
        if !keep_for_restart {
            for (durable_id, record) in &state.durable_identities {
                let owner_ok =
                    owner.is_none_or(|owner| self.access_owned_by(owner, &record.owner_user_id));
                if owner_ok && id.is_none_or(|target| target == durable_id.as_str()) {
                    revoked_durable_ids.insert(durable_id.clone());
                }
            }
            if let Some(target_grant_id) = id {
                if let Some(grant) = state.grants.get(target_grant_id) {
                    if owner.is_none_or(|owner| {
                        self.access_owned_by(owner, &grant.summary.owner_user_id)
                    }) {
                        if let Some(durable_id) = &grant.summary.durable_identity_id {
                            revoked_durable_ids.insert(durable_id.clone());
                        }
                    }
                }
            }
        }
        let ids = state
            .grants
            .iter()
            .filter(|(key, grant)| {
                let matches_id = id.is_none_or(|id| id == key.as_str())
                    || grant
                        .summary
                        .durable_identity_id
                        .as_deref()
                        .is_some_and(|did| revoked_durable_ids.contains(did));
                matches_id
                    && owner.is_none_or(|owner| {
                        self.access_owned_by(owner, &grant.summary.owner_user_id)
                    })
                    && !(keep_for_restart && grant.survives_restart())
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let count = ids.len();
        let revoked = ids
            .into_iter()
            .filter_map(|id| state.grants.remove(&id))
            .collect::<Vec<_>>();
        let revoked_durables = revoked_durable_ids
            .iter()
            .filter_map(|did| state.durable_identities.remove(did))
            .collect::<Vec<_>>();
        let durable_count = revoked_durables.len();
        for grant in &revoked {
            state.remember_ended(grant, reason);
            state.ending.insert(grant.summary.grant_id.clone());
        }
        if !revoked.is_empty() || sudo_count > 0 || reach_count > 0 {
            state.grant_ended.notify_waiters();
        }
        let pending_keys = state
            .pending
            .iter()
            .filter(|(_, grant)| {
                id.is_none_or(|id| id == grant.summary.grant_id)
                    && owner.is_none_or(|owner| {
                        self.access_owned_by(owner, &grant.summary.owner_user_id)
                    })
            })
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        let pending = pending_keys
            .into_iter()
            .filter_map(|key| state.pending.remove(&key))
            .collect::<Vec<_>>();
        // A `--no-wait` request is polled through `access status`. Its waiting task finds the
        // request gone and records nothing, so the cancellation is recorded here, under the lock
        // that removed it: a newer request from the same holder clears it when it is submitted.
        let ended = Refusal::ended_by(reason);
        for grant in &pending {
            state.remember_request_outcome(
                &grant.holder,
                KernelAccessStatusReason {
                    code: ended.code().into(),
                    message: ended.message().into(),
                },
            );
        }
        // Targeted revocation invalidates only its own pending requests. The
        // generation fence is reserved for a kernel-wide reset/shutdown.
        if id.is_none() && owner.is_none() {
            state.generation = state.generation.wrapping_add(1);
        }
        drop(state);
        #[cfg(any(test, feature = "test-support"))]
        pause_grant_teardown(&revoked);
        let mut audit_error = sudo_result.err();
        if reach_count > 0 {
            if let Err(error) = self.end_dead_reach_subscriptions() {
                audit_error.get_or_insert(error);
            }
        }
        let (settled, owed_error) = self.settle_owed_ends(owner, id);
        if audit_error.is_none() {
            audit_error = owed_error;
        }
        for record in revoked_durables {
            if let Err(error) = self.owned.durable_state_store.append_event(
                "kernel_access.durable_identity",
                Some(record.identity_id.clone()),
                serde_json::json!({
                    "outcome": "revoked",
                    "identity": record,
                    "reason": reason,
                }),
            ) {
                audit_error.get_or_insert(error);
            }
        }
        for grant in revoked {
            job_cover::remove_job_files(&grant.covered_jobs);
            self.retire_notification_grants(Some(&grant.summary.grant_id));
            self.end_work_of_grant(&grant.summary.grant_id);
            if let Err(error) = self.end_grant(OwedEnd {
                grant: grant.summary,
                covered: grant.covered,
                covered_jobs: grant.covered_jobs,
                outcome: "revoked".into(),
                reason: reason.into(),
                recorded: false,
            }) {
                audit_error.get_or_insert(error);
            }
        }
        for grant in pending {
            self.cancel_access_prompt(&grant.summary, "grant");
        }
        // Extension prompts for revoked grants are removed in the same mutation.
        let prompts = self
            .owned
            .pending_interactions
            .write()
            .iter()
            .filter_map(|(key, pending)| {
                let prompt = pending.passkey_prompt.as_ref()?;
                (prompt.kind == PasskeyPromptKind::AccessExtension
                    && owner.is_none_or(|owner| {
                        pending
                            .kernel_operation_owner
                            .as_deref()
                            .is_some_and(|recorded| self.access_owned_by(owner, recorded))
                    })
                    && id.is_none_or(|id| key == &format!("{id}-extension")))
                .then(|| (pending.session_id.clone(), key.clone()))
            })
            .collect::<Vec<_>>();
        for (session, interaction) in prompts {
            let _ = self
                .owned
                .timeout_runtime_interaction(&session, &interaction);
        }
        if let Some(error) = audit_error {
            return Err(error);
        }
        Ok(count + durable_count + sudo_count + reach_count + settled)
    }

    pub fn cancel_access_prompt(&self, grant: &KernelAccessGrant, action: &str) {
        let _ = self.owned.timeout_runtime_interaction(
            crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE,
            &format!("{}-{action}", grant.grant_id),
        );
    }

    /// Called by both the pump and each request/delivery. Revocations do not wait for inbound traffic.
    pub fn sweep_kernel_access(&self) {
        self.sweep_kernel_access_at(Instant::now());
    }

    pub fn sweep_kernel_access_at(&self, now: Instant) {
        self.sweep_sudo();
        self.sweep_silent_machines(now);
        self.sweep_reach_covered_jobs();
        // A job's grant ends with the run that started the job, whether or not a wait is
        // pending: its inbox then holds the ending receipt and follows nothing more.
        let holders = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grants
            .iter()
            .map(|(id, grant)| (id.clone(), grant.holder.clone()))
            .collect::<Vec<_>>();
        let run_ended = holders
            .into_iter()
            .filter(|(_, holder)| self.job_outlived_its_run(holder))
            .map(|(id, _)| id)
            .collect::<std::collections::HashSet<_>>();
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        let expired = state
            .grants
            .iter()
            .filter_map(|(id, grant)| {
                let reason = grant
                    .ended_reason(now)
                    .or_else(|| run_ended.contains(id).then_some("run_ended"))?;
                Some((id.clone(), reason))
            })
            .collect::<Vec<_>>();
        let removed = expired
            .into_iter()
            .filter_map(|(id, reason)| state.grants.remove(&id).map(|grant| (grant, reason)))
            .collect::<Vec<_>>();
        for (grant, reason) in &removed {
            state.remember_ended(grant, reason);
            state.ending.insert(grant.summary.grant_id.clone());
        }
        if !removed.is_empty() {
            state.grant_ended.notify_waiters();
        }
        let exited = state
            .grants
            .values_mut()
            .flat_map(|grant| {
                let (live, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut grant.covered)
                    .into_iter()
                    .partition(|process| !process.gone());
                grant.covered = live;
                gone.into_iter()
                    .map(|process| (grant.summary.clone(), process))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        drop(state);
        for (grant, process) in exited {
            let _ = self.audit_cover(&grant, &process, "cover_ended", Some("process_exit"));
        }
        let _ = self.settle_owed_ends(None, None);
        for (grant, reason) in removed {
            job_cover::remove_job_files(&grant.covered_jobs);
            self.retire_notification_grants(Some(&grant.summary.grant_id));
            self.end_work_of_grant(&grant.summary.grant_id);
            self.cancel_access_prompt(&grant.summary, "extension");
            let _ = self.end_grant(OwedEnd {
                grant: grant.summary,
                covered: grant.covered,
                covered_jobs: grant.covered_jobs,
                outcome: if reason == "expiry" {
                    "expired"
                } else {
                    "revoked"
                }
                .into(),
                reason: reason.into(),
                recorded: false,
            });
        }
    }

    /// The grants that cover `peer`, nearest holder first. A process the OS can't
    /// identify just now is `Unconfirmed`: that refuses this one request, retryably,
    /// and ends nothing.
    pub fn access_grants_for(&self, peer: &ProcessIdentity) -> Result<Vec<Grant>, Refusal> {
        self.sweep_kernel_access();
        let chain = match process::ancestry(peer) {
            Ok(chain) => chain,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(Refusal::Unconfirmed),
        };
        // A managed process can use only the grant bound to its own dedicated provider.
        // This also prevents an outside grant held above the kernel from reaching its agents.
        let (kernel, _) = process::inspect(std::process::id()).map_err(|_| Refusal::Unconfirmed)?;
        // A managed agent process uses only the grant bound to its own provider. Any other kernel child is
        // covered only by a shell the owner opened in their own terminal: that grant is kernel-made.
        let launched_by_kernel = chain.contains(&kernel);
        let agent_holder = if launched_by_kernel {
            self.access_agent_of_chain(&chain).map(|(holder, _)| holder)
        } else {
            None
        };
        let mut grants: Vec<_> = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grants
            .values()
            .filter(|grant| match (launched_by_kernel, agent_holder) {
                (false, _) => true,
                (true, Some(holder)) => &grant.holder == holder,
                (true, None) => grant.summary.grant_id.starts_with(OWNER_SHELL_GRANT_PREFIX),
            })
            .filter_map(|grant| {
                let distance = grant.covering(&chain)?;
                (!grant.holder.gone()).then(|| (distance, grant.clone()))
            })
            .collect();
        // The nearest holder's grant comes first, the requester's own before
        // any inherited one, so separate invocations of one command series
        // keep the same grant and event inbox. Authority is local-kernel-wide.
        grants.sort_by_key(|(distance, _)| *distance);
        Ok(grants.into_iter().map(|(_, grant)| grant).collect())
    }

    /// Why access ended for a peer that sits under a holder whose grant has ended.
    pub fn access_end_for(&self, peer: &ProcessIdentity) -> Option<Refusal> {
        let chain = process::ancestry(peer).ok()?;
        let state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        chain.iter().find_map(|ancestor| {
            state
                .ended
                .iter()
                .find_map(|(known, refusal)| (known == ancestor).then_some(*refusal))
        })
    }

    /// Whether an uncovered same-UID, same-PID-namespace local Unix peer is an owner
    /// diagnostic shell allowed to read local `GetDaemonHealth` without a grant.
    ///
    /// Refuses nested PID namespaces (provider sandboxes), kernel-launched children
    /// (such as non-owner Room agents, hooks, or workers), and processes with an
    /// installed provider harness anywhere in their verified OS ancestry.
    pub fn is_local_owner_diagnostic_peer(&self, peer: &ProcessIdentity) -> Result<bool, Refusal> {
        let chain = match process::ancestry(peer) {
            Ok(chain) => chain,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(Refusal::Unconfirmed),
        };
        let in_nested_pid_namespace = match process::in_nested_pid_namespace(peer.pid) {
            Ok(nested) => nested,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(Refusal::Unconfirmed),
        };
        let (kernel, _) = process::inspect(std::process::id()).map_err(|_| Refusal::Unconfirmed)?;
        Ok(local_owner_diagnostic_chain_allowed(
            &chain,
            &kernel,
            in_nested_pid_namespace,
            crate::runtime::kernel_access::requester::has_provider_harness,
        ))
    }

    /// Whether the grant still serves a delivery to `peer`. A peer the OS can't read
    /// just now still does: the next confirmed answer decides.
    /// A job's grant serves it only while the run that started it is live, as admission does.
    pub fn access_grant_live(&self, id: &str, peer: &ProcessIdentity) -> bool {
        self.sweep_kernel_access();
        let holder = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grants
            .get(id)
            .filter(|grant| {
                grant.holder.may_contain(peer)
                    || grant
                        .covered
                        .iter()
                        .any(|process| process.may_contain(peer))
            })
            .map(|grant| grant.holder.clone());
        holder.is_some_and(|holder| !self.job_outlived_its_run(&holder))
    }

    pub fn access_grant_summary(&self, id: &str) -> Option<KernelAccessGrant> {
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grants
            .get(id)
            .map(|grant| grant.summary.clone())
    }

    pub fn list_kernel_access(&self, owner: &str) -> Vec<KernelAccessGrant> {
        self.sweep_kernel_access();
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grants
            .values()
            .filter(|grant| self.access_owned_by(owner, &grant.summary.owner_user_id))
            .map(Grant::listed)
            .collect()
    }

    pub fn list_durable_kernel_access_identities(
        &self,
        owner: &str,
    ) -> Vec<DurableKernelAccessIdentity> {
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .durable_identities
            .values()
            .filter(|record| self.access_owned_by(owner, &record.owner_user_id))
            .map(DurableIdentityRecord::summary)
            .collect()
    }

    pub fn record_durable_identity(
        &self,
        state: &mut AccessState,
        owner_user_id: &str,
        holder: &ProcessIdentity,
        harness: Option<String>,
    ) -> Result<String, DaemonError> {
        if let Some(existing) = state.durable_identities.values().find(|record| {
            self.access_owned_by(owner_user_id, &record.owner_user_id)
                && record.matches(holder, harness.as_deref())
        }) {
            return Ok(existing.identity_id.clone());
        }
        let identity_id = format!("{DURABLE_IDENTITY_PREFIX}{:016x}", rand::random::<u64>());
        let record = DurableIdentityRecord {
            identity_id: identity_id.clone(),
            owner_user_id: owner_user_id.to_owned(),
            uid: holder.uid,
            executable: holder.executable.clone(),
            harness,
            approved_at_ms: crate::session::unix_epoch_ms(),
        };
        self.owned.durable_state_store.append_event(
            "kernel_access.durable_identity",
            Some(identity_id.clone()),
            serde_json::json!({
                "outcome": "approved",
                "identity": record,
            }),
        )?;
        state.durable_identities.insert(identity_id.clone(), record);
        Ok(identity_id)
    }

    /// The owner's own terminal shell: an until-exit grant held by the shell, made by the kernel itself.
    pub fn admit_owner_shell_access(&self, shell_pid: u32) -> Result<(), DaemonError> {
        let (holder, _) =
            process::inspect(shell_pid).map_err(|_| error("the terminal's shell is gone"))?;
        let id = format!("{OWNER_SHELL_GRANT_PREFIX}{:016x}", rand::random::<u64>());
        let summary = KernelAccessGrant {
            covered: Vec::new(),
            covered_jobs: Vec::new(),
            grant_id: id.clone(),
            owner_user_id: self.owned.config_projection.local_owner_user_id(),
            holder_pid: holder.pid,
            holder_executable: holder.executable.clone(),
            holder_harness: None,
            term: KernelAccessTerm::UntilHolderExits,
            expires_at_ms: None,
            durable_identity_id: None,
        };
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        self.admit_grant_because(
            &mut state,
            id,
            summary,
            holder,
            None,
            Some("owner_terminal"),
        )
    }

    /// Only Unix admission calls this, with an identity captured from the socket.
    pub async fn request_kernel_access(
        &self,
        peer: ProcessIdentity,
        request: RequestKernelAccessRequest,
    ) -> Result<KernelAccessGrant, DaemonError> {
        match self.submit_kernel_access(&peer, &request)? {
            AccessSubmission::Granted(grant) => Ok(grant),
            AccessSubmission::Pending(pending) => {
                self.decide_kernel_access(pending, Some(&peer)).await
            }
        }
    }

    /// Resolve a managed agent from the process record before accepting any holder. OS ancestry
    /// also distinguishes an outside requester from a kernel child with no dedicated agent run.
    pub fn access_requester(
        &self,
        peer: &ProcessIdentity,
        holder_pid: Option<u32>,
    ) -> Result<(ProcessIdentity, Option<crate::agent::AgentInstance>), DaemonError> {
        let chain = process::ancestry(peer).map_err(|_| Refusal::Unconfirmed.error())?;
        if let Some((holder, agent)) = self.access_agent_of_chain(&chain) {
            let config = self.owned.config_projection.snapshot();
            if !self
                .owned
                .config_projection
                .is_kernel_owner(&config.daemon_id, agent.owner_user_id())
            {
                return Err(Refusal::AgentUnavailable.error());
            }
            if holder_pid.is_some_and(|pid| pid != holder.pid) {
                return Err(Refusal::NotCovered.error());
            }
            return Ok((holder.clone(), Some(agent)));
        }
        if chain
            .iter()
            .any(|identity| identity.pid == std::process::id())
        {
            return Err(Refusal::AgentUnavailable.error());
        }
        let holder = match holder_pid {
            Some(pid) => process::holder(peer, pid).map_err(|error| match error {
                process::HolderLookupError::NotAncestor => Refusal::HolderOutside.error(),
                process::HolderLookupError::Unconfirmed => Refusal::Unconfirmed.error(),
            })?,
            None => {
                crate::runtime::kernel_access::requester::default_holder(peer).map_err(|error| {
                    match error {
                    crate::runtime::kernel_access::requester::DefaultHolderError::Unavailable => {
                        Refusal::HolderUnavailable.error()
                    }
                    crate::runtime::kernel_access::requester::DefaultHolderError::Unconfirmed => {
                        Refusal::Unconfirmed.error()
                    }
                }
                })?
            }
        };
        Ok((holder, None))
    }

    /// Validates a request and records it as pending, or admits a standing holder at once.
    pub fn submit_kernel_access(
        &self,
        peer: &ProcessIdentity,
        request: &RequestKernelAccessRequest,
    ) -> Result<AccessSubmission, DaemonError> {
        let (holder, agent) = self.access_requester(peer, request.holder_pid)?;
        if agent.is_none()
            && crate::runtime::kernel_access::requester::is_transient_wrapper(&holder.executable)
        {
            return Err(Refusal::HolderUnavailable.error());
        }
        let purpose = request
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if purpose
            .is_some_and(|text| text.chars().count() > 240 || text.chars().any(char::is_control))
        {
            return Err(error(
                "Use a single line of up to 240 characters for the access reason.",
            ));
        }
        let daemon_config = self.owned.config_projection.snapshot();
        let redacted_reason = purpose
            .map(crate::secret_redaction::redact_secrets)
            .map(std::borrow::Cow::into_owned);
        let agent_origin = if let Some(agent) = &agent {
            let room = self.owned.session_store.get_session(agent.session_id())?;
            Some(ManagedAgentOrigin {
                agent_id: agent.id().to_owned(),
                agent_name: agent
                    .alias()
                    .unwrap_or_else(|| agent.agent_ref())
                    .to_owned(),
                room_name: room.alias().unwrap_or_else(|| room.id()).to_owned(),
            })
        } else {
            None
        };
        if (request.durable || request.reattach_only) && agent.is_some() {
            return Err(error(
                "Durable re-attach is only for external agents, not Room agents.",
            ));
        }
        if (request.durable || request.reattach_only)
            && matches!(request.term, Some(KernelAccessTerm::Minutes(_)))
        {
            return Err(error(
                "Durable access cannot use --minutes; it lasts until revoked.",
            ));
        }
        let config = daemon_config.user_config.kernel_access.clone();
        let term = request
            .term
            .unwrap_or(if request.durable || request.reattach_only {
                KernelAccessTerm::UntilHolderExits
            } else {
                KernelAccessTerm::Minutes(config.grant_default_minutes)
            });
        if let KernelAccessTerm::Minutes(minutes) = term {
            if minutes == 0 || minutes > config.grant_max_minutes {
                return Err(error("requested lifetime exceeds kernel access policy"));
            }
        }
        let id = format!("access-{:016x}", rand::random::<u64>());
        let key = (holder.pid, holder.start, holder.executable.clone());
        let owner_user_id = self.owned.config_projection.local_owner_user_id();
        let mut summary = KernelAccessGrant {
            covered: Vec::new(),
            covered_jobs: Vec::new(),
            grant_id: id.clone(),
            owner_user_id: owner_user_id.clone(),
            holder_pid: holder.pid,
            holder_executable: holder.executable.clone(),
            holder_harness: crate::runtime::kernel_access::requester::project(&holder)
                .provider_harness,
            term,
            expires_at_ms: None,
            durable_identity_id: None,
        };
        let standing = agent.is_none()
            && term == KernelAccessTerm::UntilHolderExits
            && summary.holder_harness.as_deref().is_some_and(|harness| {
                crate::config::read_standing_holders(daemon_config.user_config_path())
                    .iter()
                    .any(|entry| entry.harness == harness && entry.executable == holder.executable)
            });
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        let matched_durable_id = (agent.is_none() && term == KernelAccessTerm::UntilHolderExits)
            .then(|| {
                state
                    .durable_identities
                    .values()
                    .find(|record| {
                        self.access_owned_by(&owner_user_id, &record.owner_user_id)
                            && record.matches(&holder, summary.holder_harness.as_deref())
                    })
                    .map(|record| record.identity_id.clone())
            })
            .flatten();
        if state
            .pending
            .keys()
            .any(|p| p.0 == holder.pid && p.1 == holder.start)
            || state.grants.values().any(|grant| grant.holder == holder)
        {
            return Err(error("this holder already has a grant or pending request"));
        }
        state.request_outcomes.retain(|(known, _)| known != &holder);
        if let Some(durable_id) = matched_durable_id {
            summary.durable_identity_id = Some(durable_id);
            self.admit_grant_because(
                &mut state,
                id,
                summary.clone(),
                holder,
                None,
                Some("durable_reattach"),
            )?;
            return Ok(AccessSubmission::Granted(summary));
        }
        if standing {
            // The owner approved this harness and executable in the config file; the
            // grant is an ordinary until-exit grant, audited with its own reason.
            self.admit_grant_because(
                &mut state,
                id,
                summary.clone(),
                holder,
                None,
                Some("standing_policy"),
            )?;
            return Ok(AccessSubmission::Granted(summary));
        }
        if request.reattach_only {
            return Err(Refusal::NotCovered.error());
        }
        let deadline_ms = crate::session::unix_epoch_ms()
            .saturating_add(u64::from(config.request_timeout_minutes) * 60_000);
        state.pending.insert(
            key.clone(),
            PendingGrant {
                summary: summary.clone(),
                holder: holder.clone(),
                deadline_ms,
            },
        );
        Ok(AccessSubmission::Pending(Box::new(PendingAccess {
            generation: state.generation,
            summary,
            holder,
            key,
            deadline_ms,
            reason: redacted_reason,
            agent: agent_origin,
            extend_notice_minutes: config.grant_extend_notice_minutes,
            durable: request.durable,
        })))
    }

    /// Opens the owner access card for `pending` before returning to a caller. If opening fails,
    /// clears `pending` and records the refusal outcome so `--no-wait` never leaves a phantom
    /// pending entry or drops the error.
    pub async fn open_kernel_access_decision(
        &self,
        pending: &PendingAccess,
    ) -> Result<OpenedAccessDecision, DaemonError> {
        match self
            .open_access_decision(
                &pending.summary,
                &pending.holder,
                "grant",
                pending.deadline_ms,
                AccessDecisionContext {
                    reason: pending.reason.as_deref(),
                    agent: pending.agent.as_ref().map(ManagedAgentOrigin::as_ref),
                    durable: pending.durable,
                },
            )
            .await
        {
            Ok(opened) => {
                let still_pending = {
                    let state = self
                        .owned
                        .kernel_access
                        .lock()
                        .expect("access state poisoned");
                    state.generation == pending.generation
                        && state
                            .pending
                            .get(&pending.key)
                            .is_some_and(|entry| entry.summary.grant_id == pending.summary.grant_id)
                };
                if !still_pending {
                    self.cancel_access_prompt(&pending.summary, "grant");
                    return Err(Refusal::Ended.error());
                }
                Ok(opened)
            }
            Err(error) => {
                let mut state = self
                    .owned
                    .kernel_access
                    .lock()
                    .expect("access state poisoned");
                let admitted = state
                    .pending
                    .get(&pending.key)
                    .is_some_and(|entry| entry.summary.grant_id == pending.summary.grant_id);
                if admitted && state.generation == pending.generation {
                    state.pending.remove(&pending.key);
                    let mapped = Refusal::exact(&error)
                        .map(Refusal::transport_error)
                        .unwrap_or_else(|| {
                            crate::transport::kernel_protocol::map_kernel_error(&error)
                        });
                    state.remember_request_outcome(
                        &pending.holder,
                        KernelAccessStatusReason {
                            code: mapped.code,
                            message: mapped.message,
                        },
                    );
                }
                Err(error)
            }
        }
    }

    /// Asks the owner and admits the grant. `requester` is the blocking caller, which must
    /// still be there; a `--no-wait` request binds to the holder alone.
    pub async fn decide_kernel_access(
        &self,
        pending: Box<PendingAccess>,
        requester: Option<&ProcessIdentity>,
    ) -> Result<KernelAccessGrant, DaemonError> {
        let opened = self.open_kernel_access_decision(&pending).await?;
        self.complete_kernel_access_decision(pending, requester, opened)
            .await
    }

    /// Awaits an already-opened owner access card and settles the pending grant.
    pub async fn complete_kernel_access_decision(
        &self,
        pending: Box<PendingAccess>,
        requester: Option<&ProcessIdentity>,
        opened: OpenedAccessDecision,
    ) -> Result<KernelAccessGrant, DaemonError> {
        let PendingAccess {
            generation,
            summary,
            holder,
            key,
            deadline_ms,
            agent,
            extend_notice_minutes,
            durable,
            ..
        } = *pending;
        let result = self
            .await_access_decision(&summary, &holder, "grant", deadline_ms, opened)
            .await;
        let same_agent = agent.as_ref().is_none_or(|origin| {
            self.access_requester(&holder, Some(holder.pid))
                .is_ok_and(|(_, found)| found.is_some_and(|a| a.id() == origin.agent_id))
        });
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        let admitted = state
            .pending
            .get(&key)
            .is_some_and(|pending| pending.summary.grant_id == summary.grant_id);
        if !admitted || state.generation != generation {
            return Err(Refusal::Ended.error());
        }
        state.pending.remove(&key);
        let term = match result {
            Ok(term) => term,
            Err(error) => {
                let mapped = Refusal::exact(&error)
                    .map(Refusal::transport_error)
                    .unwrap_or_else(|| crate::transport::kernel_protocol::map_kernel_error(&error));
                state.remember_request_outcome(
                    &holder,
                    KernelAccessStatusReason {
                        code: mapped.code,
                        message: mapped.message,
                    },
                );
                return Err(error);
            }
        };
        // The requester sat inside the holder when the request arrived (checked on submit),
        // and the grant binds to the holder identity the owner saw, not to the requester.
        if !same_agent || !holder.alive() || requester.is_some_and(|peer| !peer.alive()) {
            state.remember_request_outcome(
                &holder,
                KernelAccessStatusReason {
                    code: Refusal::Ended.code().into(),
                    message: Refusal::Ended.message().into(),
                },
            );
            // Ending the request also locks the access store to track owed audit work.
            drop(state);
            self.audit_access(&summary, "revoked", Some("authorization_invalidated"))?;
            return Err(Refusal::Ended.error());
        }
        let mut summary = summary;
        summary.term = term;
        let clock = match term {
            KernelAccessTerm::Minutes(minutes) => {
                summary.expires_at_ms = Some(
                    crate::session::unix_epoch_ms().saturating_add(u64::from(minutes) * 60_000),
                );
                summary.durable_identity_id = None;
                Some(GrantClock::new(minutes, extend_notice_minutes))
            }
            KernelAccessTerm::UntilHolderExits => {
                if durable {
                    let identity_id = self.record_durable_identity(
                        &mut state,
                        &summary.owner_user_id,
                        &holder,
                        summary.holder_harness.clone(),
                    )?;
                    summary.durable_identity_id = Some(identity_id);
                }
                None
            }
        };
        let id = summary.grant_id.clone();
        self.admit_grant(&mut state, id, summary.clone(), holder, clock)?;
        Ok(summary)
    }

    /// Where the holder's access stands, for that identity only: never the caller's grant
    /// reported for another process.
    pub fn kernel_access_status(
        &self,
        peer: &ProcessIdentity,
        holder_pid: Option<u32>,
    ) -> Result<KernelAccessStatus, DaemonError> {
        self.kernel_access_status_with_job(peer, holder_pid, None)
    }

    /// `kernel_access_status` with an optional Unix scheduled-job credential.
    pub fn kernel_access_status_with_job(
        &self,
        peer: &ProcessIdentity,
        holder_pid: Option<u32>,
        job_token: Option<&str>,
    ) -> Result<KernelAccessStatus, DaemonError> {
        if holder_pid.is_none() {
            if let Some(token) = job_token {
                match self.access_grant_for_job_token(peer, token) {
                    Ok(Some((grant, job_name))) => {
                        let listed = grant.listed();
                        let follows = Some(self.outside_follow_count(&listed.grant_id)? as u32);
                        return Ok(KernelAccessStatus {
                            state: KernelAccessHolderState::Granted,
                            holder_pid: grant.holder.pid,
                            holder_harness: listed.holder_harness.clone(),
                            holder_executable: grant.holder.executable,
                            grant: Some(listed),
                            follows,
                            kernels: Vec::new(),
                            reason: Some(KernelAccessStatusReason {
                                code: "kernel_access_covered_job".into(),
                                message: format!(
                                    "This process is covered as scheduled job '{job_name}'."
                                ),
                            }),
                        });
                    }
                    Err(refusal) if refusal.is_ended() => {
                        return Ok(KernelAccessStatus {
                            state: KernelAccessHolderState::Ended,
                            holder_pid: peer.pid,
                            holder_harness: crate::runtime::kernel_access::requester::project(peer)
                                .provider_harness,
                            holder_executable: peer.executable.clone(),
                            grant: None,
                            follows: None,
                            kernels: Vec::new(),
                            reason: Some(KernelAccessStatusReason {
                                code: refusal.code().into(),
                                message: refusal.message().into(),
                            }),
                        });
                    }
                    _ => {}
                }
                match self.reach_for_job_token(peer, token) {
                    Ok(Some((_, job_name))) => {
                        return Ok(KernelAccessStatus {
                            state: KernelAccessHolderState::Granted,
                            holder_pid: peer.pid,
                            holder_harness: crate::runtime::kernel_access::requester::project(peer)
                                .provider_harness,
                            holder_executable: peer.executable.clone(),
                            grant: None,
                            follows: None,
                            kernels: Vec::new(),
                            reason: Some(KernelAccessStatusReason {
                                code: "kernel_access_agent_job".into(),
                                message: format!(
                                    "This process is covered as scheduled job '{job_name}' under the owner's agent."
                                ),
                            }),
                        });
                    }
                    Err(refusal) if refusal.is_ended() => {
                        return Ok(KernelAccessStatus {
                            state: KernelAccessHolderState::Ended,
                            holder_pid: peer.pid,
                            holder_harness: crate::runtime::kernel_access::requester::project(peer)
                                .provider_harness,
                            holder_executable: peer.executable.clone(),
                            grant: None,
                            follows: None,
                            kernels: Vec::new(),
                            reason: Some(KernelAccessStatusReason {
                                code: refusal.code().into(),
                                message: refusal.message().into(),
                            }),
                        });
                    }
                    _ => {}
                }
            }
        }
        let (holder, _) = self.access_requester(peer, holder_pid)?;
        self.sweep_kernel_access();
        // A grant that covers the holder is its access too: the caller when no holder is named,
        // otherwise the named process, which is the caller or one of its ancestors.
        let covering = match holder_pid {
            None => self.access_grants_for(peer).ok().unwrap_or_default(),
            Some(_) => self.access_grants_for(&holder).ok().unwrap_or_default(),
        };
        let state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        let grant = state
            .grants
            .values()
            .find(|grant| grant.holder == holder)
            .map(Grant::listed)
            .or_else(|| covering.first().map(Grant::listed));
        let pending = state
            .pending
            .get(&(holder.pid, holder.start, holder.executable.clone()))
            .map(|pending| pending.deadline_ms);
        let ended = state
            .ended
            .iter()
            .find(|(known, _)| known == &holder)
            .map(|(_, refusal)| KernelAccessStatusReason {
                code: refusal.code().into(),
                message: refusal.message().into(),
            })
            .or_else(|| {
                state
                    .request_outcomes
                    .iter()
                    .find(|(known, _)| known == &holder)
                    .map(|(_, reason)| reason.clone())
            });
        let holder_harness =
            crate::runtime::kernel_access::requester::project(&holder).provider_harness;
        let owner_user_id = self.owned.config_projection.local_owner_user_id();
        let durable_available = grant.is_none()
            && pending.is_none()
            && ended.is_none()
            && state.durable_identities.values().any(|record| {
                self.access_owned_by(&owner_user_id, &record.owner_user_id)
                    && record.matches(&holder, holder_harness.as_deref())
            });
        // The follow count reads the grant again under this lock: let go of it first.
        drop(state);
        // The owner's agent and what runs under it act with the owner's authority and hold no
        // grant: its status says so, as its access request does (row 776).
        let agent_access = grant.is_none()
            && self
                .reach_for_peer(if holder_pid.is_some() { &holder } else { peer })
                .is_ok();
        let (state, reason) = match (grant.is_some(), pending, ended) {
            (true, _, _) => (KernelAccessHolderState::Granted, None),
            (false, None, None) if agent_access => (
                KernelAccessHolderState::Granted,
                Some(KernelAccessStatusReason {
                    code: "kernel_access_agent".into(),
                    message: "This process runs under the owner's agent and has the owner's access through it; it needs no grant. A background process it starts keeps that access after its shell exits once covered: chariox access cover --pid <pid>.".into(),
                }),
            ),
            (false, Some(deadline), _) => (
                KernelAccessHolderState::Pending,
                Some(KernelAccessStatusReason {
                    code: "kernel_access_pending".into(),
                    message: format!(
                        "Waiting for the owner. This request expires at {}.",
                        access_time(deadline)
                    ),
                }),
            ),
            (false, None, Some(reason)) => (KernelAccessHolderState::Ended, Some(reason)),
            (false, None, None) if durable_available => (
                KernelAccessHolderState::NotRequested,
                Some(KernelAccessStatusReason {
                    code: "kernel_access_durable_reattach_available".into(),
                    message: "This identity has durable access; run `chariox access reattach` to re-attach without owner approval.".into(),
                }),
            ),
            (false, None, None) => (KernelAccessHolderState::NotRequested, None),
        };
        let follows = grant
            .as_ref()
            .map(|grant| self.outside_follow_count(&grant.grant_id))
            .transpose()?
            .map(|count| count as u32);
        Ok(KernelAccessStatus {
            state,
            holder_pid: holder.pid,
            holder_harness,
            holder_executable: holder.executable,
            grant,
            follows,
            reason,
            kernels: Vec::new(),
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn admit_test_grant(&self, grant_id: &str, holder: ProcessIdentity) {
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        let summary = KernelAccessGrant {
            grant_id: grant_id.into(),
            owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            holder_pid: holder.pid,
            holder_executable: holder.executable.clone(),
            holder_harness: None,
            term: KernelAccessTerm::UntilHolderExits,
            expires_at_ms: None,
            covered: Vec::new(),
            covered_jobs: Vec::new(),
            durable_identity_id: None,
        };
        state.grants.insert(
            grant_id.into(),
            Grant {
                summary,
                holder,
                covered: Vec::new(),
                covered_jobs: Vec::new(),
                adopted: Vec::new(),
                clock: None,
            },
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_passkey_prompt_count(&self) -> usize {
        self.owned
            .pending_interactions
            .write()
            .values()
            .filter(|pending| {
                pending.belongs_to(&self.owned.session_store) && pending.passkey_prompt.is_some()
            })
            .count()
    }

    /// Records a granted request and makes it live.
    pub fn admit_grant(
        &self,
        state: &mut AccessState,
        id: String,
        summary: KernelAccessGrant,
        holder: ProcessIdentity,
        clock: Option<GrantClock>,
    ) -> Result<(), DaemonError> {
        self.admit_grant_because(state, id, summary, holder, clock, None)
    }

    /// `reason` marks a grant the owner did not approve in a popup.
    pub fn admit_grant_because(
        &self,
        state: &mut AccessState,
        id: String,
        summary: KernelAccessGrant,
        holder: ProcessIdentity,
        clock: Option<GrantClock>,
        reason: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.audit_access_of_holder(&summary, Some(&holder), "granted", reason)?;
        let adopted = self.cover_running_descendants(&summary, &holder);
        state.grants.insert(
            id,
            Grant {
                summary,
                holder,
                covered: adopted.clone(),
                adopted,
                covered_jobs: Vec::new(),
                clock,
            },
        );
        state.holder_changed.notify_one();
        Ok(())
    }

    pub async fn access_decision(
        &self,
        grant: &KernelAccessGrant,
        holder: &ProcessIdentity,
        action: &str,
        deadline_ms: u64,
        context: AccessDecisionContext<'_>,
    ) -> Result<KernelAccessTerm, DaemonError> {
        let opened = self
            .open_access_decision(grant, holder, action, deadline_ms, context)
            .await?;
        self.await_access_decision(grant, holder, action, deadline_ms, opened)
            .await
    }

    pub async fn open_access_decision(
        &self,
        grant: &KernelAccessGrant,
        holder: &ProcessIdentity,
        action: &str,
        deadline_ms: u64,
        context: AccessDecisionContext<'_>,
    ) -> Result<OpenedAccessDecision, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(message) = take_forced_open_access_decision_error() {
            return Err(error(&message));
        }
        let AccessDecisionContext {
            reason,
            agent,
            durable,
        } = context;
        self.audit_access(grant, "requested", Some(action))?;
        let timeout_ms = deadline_ms.saturating_sub(crate::session::unix_epoch_ms());
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let remaining = grant
            .expires_at_ms
            .unwrap_or_default()
            .saturating_sub(crate::session::unix_epoch_ms())
            .div_ceil(60_000);
        let requester = crate::runtime::kernel_access::requester::project(holder);
        let machine_name = self.owned.config_projection.snapshot().machine_name();
        let InteractionRequest(surface, interaction) = InteractionRequest::kernel_access_grant(
            (&grant.grant_id, action),
            requester,
            machine_name.as_deref(),
            agent,
            reason,
            durable,
            (remaining, timeout_ms.div_ceil(1000).max(1)),
        );
        let rx = self
            .create_kernel_operation_interaction(
                surface,
                crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE,
                &grant.owner_user_id,
                interaction,
            )
            .await?;
        Ok(OpenedAccessDecision { rx, deadline })
    }

    pub async fn await_access_decision(
        &self,
        grant: &KernelAccessGrant,
        holder: &ProcessIdentity,
        action: &str,
        deadline_ms: u64,
        opened: OpenedAccessDecision,
    ) -> Result<KernelAccessTerm, DaemonError> {
        let OpenedAccessDecision { mut rx, deadline } = opened;
        let answer = tokio::time::timeout_at(deadline, async {
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            loop {
                tokio::select! {
                    answer = &mut rx => break answer,
                    _ = tick.tick() => {
                        if holder.gone() {
                            self.cancel_access_prompt(grant, action);
                        }
                    }
                }
            }
        })
        .await;
        match answer {
            Ok(Ok(answer)) if answer.choice_id.as_deref() == Some("approve") => {
                // The answer path already checked the reply against policy.
                match answer.reply.as_deref().filter(|reply| !reply.is_empty()) {
                    // A plain Approve resolves to the choice's reply, not a lifetime override.
                    None | Some("approve") => Ok(grant.term),
                    Some(reply) => KernelAccessTerm::from_reply(reply)
                        .ok_or_else(|| error("approval term is not recognised")),
                }
            }
            Ok(Ok(answer)) if answer.choice_id.as_deref() == Some("refuse") => {
                self.audit_access(grant, "refused", Some("owner_denied"))?;
                Err(access_request_error("kernel_access_request_denied",
                    "The owner denied kernel access. Run `chariox access request --no-wait` if you still need access.".into()))
            }
            answer => {
                self.cancel_access_prompt(grant, action);
                let expired = !holder.gone()
                    && (answer.is_err()
                        || matches!(answer, Ok(Ok(answer)) if answer.status == "timed_out"));
                if expired {
                    self.audit_access(grant, "refused", Some("request_expired"))?;
                    Err(access_request_error("kernel_access_request_expired", format!(
                        "The access request expired at {} while waiting for the owner. Run `chariox access request --no-wait` to ask again.",
                        access_time(deadline_ms),
                    )))
                } else if holder.gone() {
                    self.audit_access(grant, "refused", Some("holder_exited"))?;
                    Err(Refusal::EndedHolderExited.error())
                } else {
                    self.audit_access(grant, "refused", Some("request_ended"))?;
                    Err(Refusal::Ended.error())
                }
            }
        }
    }

    pub fn pump_kernel_access(&self) {
        self.sweep_kernel_access();
        // Dead-man for sudo window timers: the kernel pump enforces and alerts too.
        self.pump_sudo_windows(None);
        let notices = {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            state
                .grants
                .values_mut()
                .filter_map(|grant| {
                    let now = Instant::now();
                    let left = grant.time_left(now)?;
                    let clock = grant.clock.as_mut()?;
                    let lead = clock.deadline.saturating_duration_since(clock.notice);
                    if clock.notice_sent || left > lead {
                        return None;
                    }
                    clock.notice_sent = true;
                    Some((grant.summary.clone(), grant.holder.clone(), left))
                })
                .collect::<Vec<_>>()
        };
        for (summary, holder, left) in notices {
            let runtime = self.clone();
            tokio::spawn(async move {
                let deadline_ms =
                    crate::session::unix_epoch_ms().saturating_add(left.as_millis() as u64);
                let managed_origin = runtime
                    .access_requester(&holder, Some(holder.pid))
                    .ok()
                    .and_then(|(_, agent)| agent)
                    .and_then(|agent| {
                        let room = runtime
                            .owned
                            .session_store
                            .get_session(agent.session_id())
                            .ok()?;
                        Some(ManagedAgentOrigin {
                            agent_id: agent.id().to_owned(),
                            agent_name: agent
                                .alias()
                                .unwrap_or_else(|| agent.agent_ref())
                                .to_owned(),
                            room_name: room.alias().unwrap_or_else(|| room.id()).to_owned(),
                        })
                    });
                let Ok(KernelAccessTerm::Minutes(minutes)) = runtime
                    .access_decision(
                        &summary,
                        &holder,
                        "extension",
                        deadline_ms,
                        AccessDecisionContext {
                            reason: None,
                            agent: managed_origin.as_ref().map(ManagedAgentOrigin::as_ref),
                            durable: false,
                        },
                    )
                    .await
                else {
                    return;
                };
                runtime.sweep_kernel_access();
                let config = runtime
                    .owned
                    .config_projection
                    .snapshot()
                    .user_config
                    .kernel_access;
                let mut state = runtime
                    .owned
                    .kernel_access
                    .lock()
                    .expect("access state poisoned");
                if let Some(current) = state.grants.get_mut(&summary.grant_id) {
                    let Some(clock) = current.clock.as_mut() else {
                        return;
                    };
                    let minutes = minutes.min(config.grant_max_minutes);
                    current.summary.term = KernelAccessTerm::Minutes(minutes);
                    current.summary.expires_at_ms = Some(
                        crate::session::unix_epoch_ms().saturating_add(u64::from(minutes) * 60_000),
                    );
                    *clock = GrantClock::new(minutes, config.grant_extend_notice_minutes);
                    let _ = runtime.audit_access(&current.summary, "extended", None);
                }
            });
        }
    }
}

pub fn access_time(deadline_ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(deadline_ms as i64)
        .map(|time| time.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| format!("{deadline_ms} ms since the Unix epoch"))
}

pub fn access_request_error(code: &str, message: String) -> DaemonError {
    DaemonError::ExternalRequestFailed {
        code: code.into(),
        message,
        retryable: false,
    }
}

pub mod cover;
pub mod delegate;
pub mod guest_turn_gate;
pub mod job_cover;
pub mod outside_agent;
#[cfg(test)]
pub mod owner_authority_tests;
pub mod policy;
pub use policy::{
    ends_with_the_acceptance, is_agent_messages_write, is_decided_by_agent_switches, is_sms_send,
    puts_the_call_agent_on, restricted_request,
};
pub mod reach;
pub mod taken_back;

/// The last durable grant state: a live until-exit grant, or covered-process
/// ends still owed after a recorded grant end.
pub struct RecordedGrant {
    pub id: String,
    pub summary: KernelAccessGrant,
    pub holder: Option<ProcessIdentity>,
    pub covered: Vec<ProcessIdentity>,
    /// The covered processes the grant took from the holder's tree when it landed.
    pub adopted: Vec<ProcessIdentity>,
    pub covered_jobs: Vec<crate::runtime::kernel_access::CoveredJobRecord>,
    pub end: Option<(String, String)>,
}

pub fn recorded_access_grants(
    store: &crate::durable_state::DurableKernelStateStore,
) -> Result<Vec<RecordedGrant>, DaemonError> {
    let mut recorded = std::collections::BTreeMap::new();
    for event in store.load_events_by_kind("kernel_access.grant")? {
        let Some(id) = event.subject_id else { continue };
        match event.payload["outcome"].as_str() {
            Some("granted") => {
                if let Ok(summary) =
                    serde_json::from_value::<KernelAccessGrant>(event.payload["grant"].clone())
                {
                    let holder = serde_json::from_value(event.payload["holder"].clone()).ok();
                    recorded.insert(
                        id.clone(),
                        RecordedGrant {
                            id,
                            summary,
                            holder,
                            covered: Vec::new(),
                            adopted: Vec::new(),
                            covered_jobs: Vec::new(),
                            end: None,
                        },
                    );
                }
            }
            Some("covered") => {
                if let (Some(grant), Ok(process)) = (
                    recorded.get_mut(&id),
                    serde_json::from_value::<ProcessIdentity>(event.payload["process"].clone()),
                ) {
                    grant.covered.retain(|known| *known != process);
                    grant.adopted.retain(|known| *known != process);
                    if event.payload["reason"].as_str() == Some(cover::ADOPTED) {
                        grant.adopted.push(process.clone());
                    }
                    grant.covered.push(process);
                }
            }
            Some("cover_ended") => {
                if let (Some(grant), Ok(process)) = (
                    recorded.get_mut(&id),
                    serde_json::from_value::<ProcessIdentity>(event.payload["process"].clone()),
                ) {
                    grant.covered.retain(|known| *known != process);
                    grant.adopted.retain(|known| *known != process);
                    if grant.end.is_some()
                        && grant.covered.is_empty()
                        && grant.covered_jobs.is_empty()
                    {
                        recorded.remove(&id);
                    }
                }
            }
            Some("job_covered") => {
                if let (Some(grant), Some(job)) = (
                    recorded.get_mut(&id),
                    job_cover::parse_recorded_job(&event.payload["job"]),
                ) {
                    grant
                        .covered_jobs
                        .retain(|known| known.job_id != job.job_id);
                    grant.covered_jobs.push(job);
                }
            }
            Some("job_cover_ended") => {
                if let (Some(grant), Some(job_id)) = (
                    recorded.get_mut(&id),
                    event.payload["job"]["job_id"].as_str(),
                ) {
                    grant.covered_jobs.retain(|known| known.job_id != job_id);
                    if grant.end.is_some()
                        && grant.covered.is_empty()
                        && grant.covered_jobs.is_empty()
                    {
                        recorded.remove(&id);
                    }
                }
            }
            Some(outcome @ ("revoked" | "expired")) => {
                if let Some(grant) = recorded.get_mut(&id) {
                    if grant.covered.is_empty() && grant.covered_jobs.is_empty() {
                        recorded.remove(&id);
                    } else {
                        grant.end = Some((
                            outcome.into(),
                            event.payload["reason"].as_str().unwrap_or(outcome).into(),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(recorded
        .into_values()
        .filter(|grant| {
            if grant.end.is_some() {
                !grant.covered.is_empty() || !grant.covered_jobs.is_empty()
            } else {
                grant.summary.term == KernelAccessTerm::UntilHolderExits
            }
        })
        .collect())
}

/// Approved durable external-agent identities still active in durable storage.
pub fn recorded_durable_identities(
    store: &crate::durable_state::DurableKernelStateStore,
) -> Result<std::collections::BTreeMap<String, DurableIdentityRecord>, DaemonError> {
    let mut recorded = std::collections::BTreeMap::new();
    for event in store.load_events_by_kind("kernel_access.durable_identity")? {
        let Some(id) = event.subject_id else { continue };
        match event.payload["outcome"].as_str() {
            Some("approved") => {
                if let Ok(record) = serde_json::from_value::<DurableIdentityRecord>(
                    event.payload["identity"].clone(),
                ) {
                    recorded.insert(id, record);
                }
            }
            Some("revoked") => {
                recorded.remove(&id);
            }
            _ => {}
        }
    }
    Ok(recorded)
}

/// The durable identity that grant `id` stood on, also when the grant has ended.
fn recorded_identity_behind(
    store: &crate::durable_state::DurableKernelStateStore,
    id: &str,
) -> Result<Option<String>, DaemonError> {
    Ok(store
        .load_events_by_kind("kernel_access.grant")?
        .into_iter()
        .filter(|event| event.subject_id.as_deref() == Some(id))
        .find_map(|event| {
            event.payload["grant"]["durable_identity_id"]
                .as_str()
                .map(str::to_owned)
        }))
}

/// Ids of the grants whose holder has not been confirmed gone (the same rule as
/// `restore_kernel_access_grants`): their event inboxes must outlive this start.
pub fn grant_inboxes_to_keep(
    store: &crate::durable_state::DurableKernelStateStore,
) -> Result<Vec<String>, DaemonError> {
    Ok(recorded_access_grants(store)?
        .into_iter()
        .filter(|grant| {
            grant.end.is_none() && grant.holder.as_ref().is_some_and(|holder| !holder.gone())
        })
        .map(|grant| grant.id)
        .collect())
}

/// A paused teardown: the grant id, the signal that it was reached, and the release.
#[cfg(any(test, feature = "test-support"))]
pub type GrantTeardownPause = (
    String,
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

/// Test hook: a revocation that took the named grant away waits here, before it writes the
/// grant's end, until the test lets it go.
#[cfg(any(test, feature = "test-support"))]
pub static GRANT_TEARDOWN_PAUSE: std::sync::Mutex<Option<GrantTeardownPause>> =
    std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
pub fn pause_grant_teardown(revoked: &[Grant]) {
    let pause = GRANT_TEARDOWN_PAUSE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take_if(|(id, ..)| revoked.iter().any(|grant| &grant.summary.grant_id == id));
    if let Some((_, reached, release)) = pause {
        let _ = reached.send(());
        let _ = release.recv();
    }
}

pub fn local_owner_diagnostic_chain_allowed(
    chain: &[ProcessIdentity],
    kernel: &ProcessIdentity,
    in_nested_pid_namespace: bool,
    is_provider_harness: impl Fn(&str) -> bool,
) -> bool {
    if chain.is_empty() || in_nested_pid_namespace {
        return false;
    }
    // Skip index 0 so in-process UnixStream::pair tests still qualify while any
    // process spawned under this kernel (collaborator Room agents, hooks, workers)
    // is refused.
    if chain.iter().skip(1).any(|ancestor| ancestor == kernel) {
        return false;
    }
    !chain
        .iter()
        .any(|process| is_provider_harness(&process.executable))
}

#[cfg(test)]
pub mod local_owner_diagnostic_tests {
    use super::{local_owner_diagnostic_chain_allowed, ProcessIdentity};

    fn identity(pid: u32, executable: &str) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            uid: 1000,
            start: pid as u64 * 10,
            version: 1,
            executable: executable.to_string(),
        }
    }

    #[test]
    fn local_owner_diagnostic_chain_policy_allows_owner_shell_and_refuses_agents_and_sandboxes() {
        let kernel = identity(500, "/usr/local/bin/chariox-kernel");
        let is_harness = |exe: &str| exe.ends_with("/claude") || exe.ends_with("/codex");

        let owner_shell = vec![
            identity(1200, "/usr/local/bin/chariox"),
            identity(1100, "/bin/bash"),
            identity(1000, "/usr/sbin/sshd"),
        ];
        assert!(local_owner_diagnostic_chain_allowed(
            &owner_shell,
            &kernel,
            false,
            is_harness,
        ));
        assert!(!local_owner_diagnostic_chain_allowed(
            &owner_shell,
            &kernel,
            true,
            is_harness,
        ));

        let harness_ancestor = vec![
            identity(1201, "/usr/local/bin/chariox"),
            identity(1101, "/bin/bash"),
            identity(1001, "/usr/local/bin/claude"),
        ];
        assert!(!local_owner_diagnostic_chain_allowed(
            &harness_ancestor,
            &kernel,
            false,
            is_harness,
        ));

        let direct_harness = vec![identity(1202, "/usr/local/bin/codex")];
        assert!(!local_owner_diagnostic_chain_allowed(
            &direct_harness,
            &kernel,
            false,
            is_harness,
        ));

        let kernel_child = vec![
            identity(1203, "/usr/local/bin/chariox"),
            identity(1103, "/bin/sh"),
            kernel.clone(),
        ];
        assert!(!local_owner_diagnostic_chain_allowed(
            &kernel_child,
            &kernel,
            false,
            is_harness,
        ));

        assert!(!local_owner_diagnostic_chain_allowed(
            &[],
            &kernel,
            false,
            is_harness,
        ));
    }
}

#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    pub fn insert_access_grant_for_test(&self, session_id: &str) -> String {
        let session = self.owned.session_store.get_session(session_id).unwrap();
        let holder = process::inspect(std::process::id()).unwrap().0;
        let id = format!("queue-access-{:016x}", rand::random::<u64>());
        let grant = Grant {
            covered: Vec::new(),
            summary: KernelAccessGrant {
                covered: Vec::new(),
                covered_jobs: Vec::new(),
                grant_id: id.clone(),
                owner_user_id: session.owner_user_id().into(),
                holder_pid: holder.pid,
                holder_executable: holder.executable.clone(),
                holder_harness: None,
                term: KernelAccessTerm::Minutes(30),
                expires_at_ms: Some(crate::session::unix_epoch_ms() + 1_800_000),

                durable_identity_id: None,
            },
            holder,
            adopted: Vec::new(),
            covered_jobs: Vec::new(),
            clock: Some(GrantClock::new(30, 5)),
        };
        self.owned
            .kernel_access
            .lock()
            .unwrap()
            .grants
            .insert(id.clone(), grant);
        id
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "kernel_access/test_support/state_helpers.rs"]
pub mod state_test_helpers;
