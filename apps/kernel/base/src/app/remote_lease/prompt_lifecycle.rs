// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::durable_state::worker_prompt_receipts::{
    WorkerPromptReceipt, WorkerPromptReceiptPhase, WorkerPromptReceiptRecord,
};
use crate::error::DaemonError;
use crate::execution_lease::{LeasedAgent, LeasedWorkflowTurnBinding, RemoteWorkflowTurnContext};
use crate::execution_lease::{LeasedPromptSteerReceipt, LeasedPromptSteerReceiptPhase};
use crate::provider::LaunchProviderRequest;
use crate::session::{PromptAttachment, PromptSubmissionOutcome};
use crate::transport::relay_peer::{
    LeasedPromptReceipt, LeasedPromptReceiptPhase, RelayPromptAttachment, RemoteGitTurnContext,
    RequiredRemoteMcp,
};

use super::provider_run::LeasedProviderRunMatch;
use super::RemoteLeaseRuntime;

#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing PreparedLeasedProviderRun typed actor payload layout"
)]
pub enum PreparedLeasedProviderRun {
    Ready(String),
    LaunchRequired(LaunchProviderRequest),
}

pub struct PreparedLeasedPromptSubmission {
    pub leased_agent: LeasedAgent,
    pub prompt: String,
    pub hidden_system_context: String,
    pub materialized_attachments: Vec<PromptAttachment>,
    pub staged_attachments: crate::prompt_attachment_storage::StagedPromptAttachmentGuard,
    pub workflow_context: Option<RemoteWorkflowTurnContext>,
    pub git_context: Option<RemoteGitTurnContext>,
    pub native_skill_selections: crate::transport::relay_peer::LeasedNativeSkills,
    pub provider_run: PreparedLeasedProviderRun,
}

fn leased_prompt_steer_receipt_projection(
    receipt: &LeasedPromptSteerReceipt,
) -> LeasedPromptReceipt {
    let phase = match receipt.phase {
        LeasedPromptSteerReceiptPhase::Dispatching => LeasedPromptReceiptPhase::SteerDispatching,
        LeasedPromptSteerReceiptPhase::Accepted => LeasedPromptReceiptPhase::SteerAccepted,
        LeasedPromptSteerReceiptPhase::Rejected => LeasedPromptReceiptPhase::SteerRejected,
    };
    LeasedPromptReceipt {
        home_prompt_id: receipt.steer_id.clone(),
        worker_provider_run_id: receipt.worker_provider_run_id.clone(),
        phase,
        target_home_prompt_id: Some(receipt.target_home_prompt_id.clone()),
        execution_lease_id: Some(receipt.execution_lease_id.clone()),
    }
}

fn leased_prompt_admission_receipt_projection(
    receipt: &WorkerPromptReceiptRecord,
) -> LeasedPromptReceipt {
    let phase = match receipt.receipt.phase {
        WorkerPromptReceiptPhase::WaitingForMemory => LeasedPromptReceiptPhase::WaitingForMemory,
        WorkerPromptReceiptPhase::Dispatching => LeasedPromptReceiptPhase::SteerDispatching,
        WorkerPromptReceiptPhase::Accepted => LeasedPromptReceiptPhase::Active,
        WorkerPromptReceiptPhase::Rejected(reason) => {
            LeasedPromptReceiptPhase::AdmissionRejected(reason)
        }
    };
    LeasedPromptReceipt {
        home_prompt_id: receipt.receipt.home_prompt_id.clone(),
        // An assigned process is not an admitted prompt. Preserve its durable
        // binding, but a definitive rejection exposes no admitted run to home.
        worker_provider_run_id: if matches!(
            receipt.receipt.phase,
            WorkerPromptReceiptPhase::Rejected(_)
        ) {
            String::new()
        } else {
            receipt
                .receipt
                .worker_provider_run_id
                .clone()
                .unwrap_or_default()
        },
        phase,
        target_home_prompt_id: None,
        execution_lease_id: Some(receipt.receipt.execution_lease_id.clone()),
    }
}

impl<'a> RemoteLeaseRuntime<'a> {
    pub fn leased_prompt_receipt_recorded(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> bool {
        self.app
            .worker_prompt_receipts
            .get(leased_agent_id, home_prompt_id)
            .is_some()
    }

    pub fn begin_leased_prompt_receipt(
        &mut self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Result<Option<WorkerPromptReceiptRecord>, DaemonError> {
        self.start_leased_prompt_receipt(
            leased_agent_id,
            home_prompt_id,
            WorkerPromptReceiptPhase::Dispatching,
        )
    }

    pub fn wait_for_leased_prompt_memory(
        &mut self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Result<(), DaemonError> {
        self.start_leased_prompt_receipt(
            leased_agent_id,
            home_prompt_id,
            WorkerPromptReceiptPhase::WaitingForMemory,
        )?;
        Ok(())
    }

    fn start_leased_prompt_receipt(
        &mut self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        phase: WorkerPromptReceiptPhase,
    ) -> Result<Option<WorkerPromptReceiptRecord>, DaemonError> {
        if home_prompt_id.trim().is_empty() {
            return Ok(None);
        }
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        if let Some(existing) = self
            .app
            .worker_prompt_receipts
            .get(leased_agent_id, home_prompt_id)
            .cloned()
        {
            if existing.receipt.execution_lease_id != leased_agent.lease_id {
                return Err(DaemonError::LocalTransport {
                    operation: "begin leased prompt admission",
                    message: "existing worker receipt belongs to a different execution lease"
                        .to_string(),
                });
            }
            return Ok(Some(existing));
        }
        let caller = self.app.leased_agent_callers.get(leased_agent_id).cloned();
        let record = WorkerPromptReceiptRecord {
            leased_agent_id: leased_agent_id.to_string(),
            receipt: WorkerPromptReceipt {
                home_prompt_id: home_prompt_id.to_string(),
                worker_provider_run_id: None,
                execution_lease_id: leased_agent.lease_id,
                phase,
            },
            caller,
            backing_prompt_id: None,
        };
        self.app.worker_prompt_receipts.persist(record)?;
        Ok(None)
    }

    pub fn update_leased_prompt_receipt(
        &mut self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        phase: WorkerPromptReceiptPhase,
        worker_provider_run_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        let mut record = self
            .app
            .worker_prompt_receipts
            .get(leased_agent_id, home_prompt_id)
            .cloned()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "update leased prompt admission receipt",
                message: "worker prompt admission receipt is missing".to_string(),
            })?;
        if let Some(worker_provider_run_id) = worker_provider_run_id {
            record.receipt.worker_provider_run_id = Some(worker_provider_run_id.to_string());
        }
        record.receipt.phase = phase;
        self.app.worker_prompt_receipts.persist(record)?;
        Ok(())
    }

    fn worker_steer_receipt(
        &self,
        leased_agent_id: &str,
        steer_id: &str,
    ) -> Option<LeasedPromptSteerReceipt> {
        self.app
            .worker_steer_receipts
            .get(leased_agent_id, steer_id)
            .map(|record| record.receipt.clone())
            .or_else(|| {
                self.app
                    .leased_agents
                    .get(leased_agent_id)?
                    .home_steer_receipts
                    .iter()
                    .find(|receipt| receipt.steer_id == steer_id)
                    .cloned()
            })
    }

    fn persist_worker_steer_receipt(
        &mut self,
        leased_agent_id: &str,
        receipt: LeasedPromptSteerReceipt,
    ) -> Result<(), DaemonError> {
        let caller = self.app.leased_agent_callers.get(leased_agent_id).cloned();
        let record = crate::durable_state::worker_steer_receipts::WorkerSteerReceiptRecord {
            leased_agent_id: leased_agent_id.to_string(),
            receipt: receipt.clone(),
            caller,
        };
        let record = self.app.worker_steer_receipts.persist(record)?;
        if let Some(leased_agent) = self.app.leased_agents.get_mut(leased_agent_id) {
            if let Some(existing) = leased_agent
                .home_steer_receipts
                .iter_mut()
                .find(|existing| existing.steer_id == record.receipt.steer_id)
            {
                *existing = record.receipt;
            } else {
                leased_agent.home_steer_receipts.push(record.receipt);
            }
        }
        Ok(())
    }

    fn validate_requested_worker_steer_receipt(
        receipt: &LeasedPromptSteerReceipt,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
        execution_lease_id: &str,
    ) -> Result<(), DaemonError> {
        if receipt.target_home_prompt_id != target_home_prompt_id
            || receipt.worker_provider_run_id != worker_provider_run_id
            || receipt.execution_lease_id != execution_lease_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile leased prompt steer receipt",
                message: "existing worker receipt conflicts with the requested steer identity"
                    .to_string(),
            });
        }
        Ok(())
    }

    pub fn leased_prompt_receipt_provider_run_id(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        if let Some(receipt) = self
            .app
            .worker_prompt_receipts
            .get(leased_agent_id, home_prompt_id)
        {
            return Ok(receipt.receipt.worker_provider_run_id.clone());
        }
        if let Some(receipt) = self
            .app
            .worker_steer_receipts
            .get(leased_agent_id, home_prompt_id)
        {
            return Ok(Some(receipt.receipt.worker_provider_run_id.clone()));
        }
        let leased_agent = self.app.leased_agents.get(leased_agent_id).ok_or_else(|| {
            DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            }
        })?;
        if let Some(receipt) = leased_agent
            .home_steer_receipts
            .iter()
            .find(|receipt| receipt.steer_id == home_prompt_id)
        {
            return Ok(Some(receipt.worker_provider_run_id.clone()));
        }
        Ok(self
            .app
            .providers
            .get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .map(|run| run.id().to_string()))
    }

    /// The exact prompt's receipt under the home's execution lease; one the worker never received
    /// is recorded now as `AdmissionRejected(NotReceived)`, so its submit, should it still arrive,
    /// is not admitted. The relay handler has authorized the caller, through its retained binding
    /// when the leased agent is gone.
    pub fn reconcile_leased_prompt_receipt(
        &mut self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        execution_lease_id: &str,
    ) -> Result<LeasedPromptReceipt, DaemonError> {
        if home_prompt_id.trim().is_empty() || execution_lease_id.trim().is_empty() {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile leased prompt receipt",
                message: "a receipt names an exact home prompt and execution lease".to_string(),
            });
        }
        let held_lease = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .map(|leased_agent| leased_agent.lease_id.as_str());
        // A leased agent has one lease. Once the agent is gone, the lease retained with its caller
        // binding and its retained receipts still name it.
        let retained_lease = match held_lease {
            Some(_) => None,
            None => self
                .retained_leased_agent_caller(leased_agent_id)?
                .map(|retained| retained.execution_lease_id),
        };
        if held_lease
            .into_iter()
            .chain(retained_lease.as_deref())
            .chain(
                self.app
                    .worker_prompt_receipts
                    .execution_lease_ids_for_leased_agent(leased_agent_id),
            )
            .any(|lease_id| lease_id != execution_lease_id)
        {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile leased prompt receipt",
                message: "the leased agent belongs to a different execution lease".to_string(),
            });
        }
        if held_lease.is_none()
            && !self.leased_prompt_receipt_recorded(leased_agent_id, home_prompt_id)
            && self
                .app
                .worker_steer_receipts
                .get(leased_agent_id, home_prompt_id)
                .is_none()
        {
            // The worker no longer holds the leased agent (a restart or a dropped lease) and kept
            // no receipt of this prompt. Leased agent ids are never reused, so no submit of it can
            // be admitted here any more: it was not received, under the lease the worker retained.
            if retained_lease.is_none() {
                return Err(DaemonError::LocalTransport {
                    operation: "reconcile leased prompt receipt",
                    message: "the worker retained no execution lease of the leased agent it lost"
                        .to_string(),
                });
            }
            return Ok(LeasedPromptReceipt {
                home_prompt_id: home_prompt_id.to_string(),
                worker_provider_run_id: String::new(),
                phase: LeasedPromptReceiptPhase::AdmissionRejected(
                    crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
                ),
                target_home_prompt_id: None,
                execution_lease_id: Some(execution_lease_id.to_string()),
            });
        }
        let lease_held = held_lease.is_some();
        self.settle_interrupted_leased_prompt_admission(
            leased_agent_id,
            home_prompt_id,
            lease_held,
        )?;
        if let Some(receipt) = self.leased_prompt_receipt(leased_agent_id, home_prompt_id)? {
            return Ok(receipt);
        }
        if self.leased_prompt_receipt_recorded(leased_agent_id, home_prompt_id) {
            // A recorded receipt that reads as none (a completion of an unknown run) stays as it is.
            return Err(DaemonError::LocalTransport {
                operation: "reconcile leased prompt receipt",
                message: "the worker receipt of this prompt is not settled yet".to_string(),
            });
        }
        self.start_leased_prompt_receipt(
            leased_agent_id,
            home_prompt_id,
            WorkerPromptReceiptPhase::Rejected(
                crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
            ),
        )?;
        self.leased_prompt_receipt(leased_agent_id, home_prompt_id)?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "reconcile leased prompt receipt",
                message: "the not-received receipt was not recorded".to_string(),
            })
    }

    /// An admission still open here was interrupted, by a restart or a hot reload that kept the
    /// lease: the reconciliation holds the admission lock, so none is still running. Its receipt
    /// tells how far it got. Before the provider run was bound the prompt never reached the
    /// provider: while the lease is held it waits, and the home sends it again. After, the turn
    /// may have started and nothing will finish it. One whose worker prompt exists is Accepted
    /// already. One that waits was answered, not interrupted.
    fn settle_interrupted_leased_prompt_admission(
        &mut self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        lease_held: bool,
    ) -> Result<(), DaemonError> {
        let Some(record) = self
            .app
            .worker_prompt_receipts
            .get(leased_agent_id, home_prompt_id)
        else {
            return Ok(());
        };
        let rejection = match record.receipt.phase {
            WorkerPromptReceiptPhase::Accepted | WorkerPromptReceiptPhase::Rejected(_) => {
                return Ok(())
            }
            WorkerPromptReceiptPhase::WaitingForMemory if lease_held => return Ok(()),
            WorkerPromptReceiptPhase::WaitingForMemory => {
                crate::transport::relay_peer::LeasedPromptRejection::NotReceived
            }
            WorkerPromptReceiptPhase::Dispatching => {
                if record.receipt.worker_provider_run_id.is_some() {
                    crate::transport::relay_peer::LeasedPromptRejection::Interrupted
                } else if lease_held {
                    return self.update_leased_prompt_receipt(
                        leased_agent_id,
                        home_prompt_id,
                        WorkerPromptReceiptPhase::WaitingForMemory,
                        None,
                    );
                } else {
                    crate::transport::relay_peer::LeasedPromptRejection::NotReceived
                }
            }
        };
        self.update_leased_prompt_receipt(
            leased_agent_id,
            home_prompt_id,
            WorkerPromptReceiptPhase::Rejected(rejection),
            None,
        )
    }

    pub fn leased_prompt_receipt(
        &mut self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Result<Option<LeasedPromptReceipt>, DaemonError> {
        if home_prompt_id.is_empty() {
            return Ok(None);
        }
        if let Some(record) = self
            .app
            .worker_prompt_receipts
            .get(leased_agent_id, home_prompt_id)
        {
            if self
                .app
                .leased_agents
                .get(leased_agent_id)
                .is_some_and(|leased_agent| {
                    leased_agent.lease_id != record.receipt.execution_lease_id
                })
            {
                return Err(DaemonError::LocalTransport {
                    operation: "query leased prompt receipt",
                    message: "worker receipt belongs to a different execution lease".to_string(),
                });
            }
            let mut projection = leased_prompt_admission_receipt_projection(record);
            if record.receipt.phase == WorkerPromptReceiptPhase::Accepted {
                if let Some(leased_agent) = self.app.leased_agents.get(leased_agent_id) {
                    if let Some(completed) =
                        leased_agent
                            .replayable_completion
                            .as_ref()
                            .filter(|completed| {
                                completed.home_prompt_id.as_deref() == Some(home_prompt_id)
                                    && leased_agent.active_home_prompt_id.as_deref()
                                        != Some(home_prompt_id)
                            })
                    {
                        // Admission proves acceptance, not permanent liveness. A
                        // settled completion supersedes its Active projection: of the exact run, or
                        // of the run a relaunch went on with. The receipt keeps the admitted run,
                        // and a drain that names it is answered for the later one.
                        if completed.provider_run_id
                            != self.successor_provider_run_id(
                                leased_agent,
                                &projection.worker_provider_run_id,
                            )
                            || !self
                                .app
                                .providers
                                .get_run(&completed.provider_run_id)
                                .is_ok_and(|run| {
                                    run.session_id() == leased_agent.backing_session_id
                                        && run.agent_instance_id()
                                            == Some(leased_agent.backing_agent_id.as_str())
                                })
                        {
                            return Ok(None);
                        }
                        projection.phase = LeasedPromptReceiptPhase::Completed;
                    }
                } else if self
                    .find_finished_leased_turn_for_prompt(leased_agent_id, home_prompt_id)?
                    .is_some()
                {
                    projection.phase = LeasedPromptReceiptPhase::Completed;
                }
            }
            return Ok(Some(projection));
        }
        if let Some(record) = self
            .app
            .worker_steer_receipts
            .get(leased_agent_id, home_prompt_id)
        {
            return Ok(Some(leased_prompt_steer_receipt_projection(
                &record.receipt,
            )));
        }
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;

        if let Some(receipt) = leased_agent
            .home_steer_receipts
            .iter()
            .find(|receipt| receipt.steer_id == home_prompt_id)
        {
            if receipt.execution_lease_id != leased_agent.lease_id
                || receipt.worker_provider_run_id.trim().is_empty()
            {
                return Ok(None);
            }
            return Ok(Some(leased_prompt_steer_receipt_projection(receipt)));
        }

        let active_match = leased_agent.active_home_prompt_id.as_deref() == Some(home_prompt_id);
        let completed_receipt = leased_agent
            .replayable_completion
            .as_ref()
            .filter(|receipt| receipt.home_prompt_id.as_deref() == Some(home_prompt_id));
        if active_match && completed_receipt.is_some() {
            return Ok(None);
        }

        if let Some(receipt) = completed_receipt {
            let Some(provider_run) = self.app.providers.get_run(&receipt.provider_run_id).ok()
            else {
                return Ok(None);
            };
            if receipt.provider_run_id.is_empty()
                || provider_run.session_id() != leased_agent.backing_session_id.as_str()
                || provider_run.agent_instance_id() != Some(leased_agent.backing_agent_id.as_str())
            {
                return Ok(None);
            }
            return Ok(Some(LeasedPromptReceipt {
                home_prompt_id: home_prompt_id.to_string(),
                worker_provider_run_id: receipt.provider_run_id.clone(),
                phase: LeasedPromptReceiptPhase::Completed,
                target_home_prompt_id: None,
                execution_lease_id: Some(leased_agent.lease_id.clone()),
            }));
        }

        if !active_match {
            return Ok(None);
        }
        let Some(active_prompt_started_at_ms) = leased_agent.active_home_prompt_started_at_ms
        else {
            return Ok(None);
        };
        let active_prompt = self.app.prompt_owner_active_prompt_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )?;
        let Some(active_prompt) = active_prompt else {
            return Ok(None);
        };
        if active_prompt.created_at_ms() != active_prompt_started_at_ms
            || !matches!(
                active_prompt.status(),
                crate::session::PromptStatus::Dispatching | crate::session::PromptStatus::Running
            )
        {
            return Ok(None);
        }
        let Some(provider_run) = self.app.providers.get_run_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        ) else {
            return Ok(None);
        };
        if provider_run.agent_instance_id() != Some(leased_agent.backing_agent_id.as_str())
            || !matches!(
                provider_run.state(),
                crate::provider::ProviderRunState::Starting
                    | crate::provider::ProviderRunState::Running
            )
        {
            return Ok(None);
        }
        Ok(Some(LeasedPromptReceipt {
            home_prompt_id: home_prompt_id.to_string(),
            worker_provider_run_id: provider_run.id().to_string(),
            phase: LeasedPromptReceiptPhase::Active,
            target_home_prompt_id: None,
            execution_lease_id: Some(leased_agent.lease_id.clone()),
        }))
    }

    pub fn reconcile_leased_prompt_steer_receipt(
        &mut self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
        execution_lease_id: &str,
    ) -> Result<LeasedPromptReceipt, DaemonError> {
        if steer_id.is_empty()
            || target_home_prompt_id.is_empty()
            || worker_provider_run_id.is_empty()
            || execution_lease_id.is_empty()
        {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile leased prompt steer receipt",
                message:
                    "steer, target prompt, worker run, and execution lease identities are required"
                        .to_string(),
            });
        }
        if let Some(record) = self
            .app
            .worker_steer_receipts
            .get(leased_agent_id, steer_id)
        {
            Self::validate_requested_worker_steer_receipt(
                &record.receipt,
                target_home_prompt_id,
                worker_provider_run_id,
                execution_lease_id,
            )?;
            let mut answer = leased_prompt_steer_receipt_projection(&record.receipt);
            if record.receipt.phase == LeasedPromptSteerReceiptPhase::Dispatching
                && !self.app.leased_agents.contains_key(leased_agent_id)
            {
                // The worker lost the leased agent (a restart or a dropped lease) inside the
                // delivery: nobody can finish it, and nobody knows whether the provider has it.
                answer.phase = LeasedPromptReceiptPhase::AdmissionRejected(
                    crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
                );
            }
            return Ok(answer);
        }
        let Some(leased_agent) = self.app.leased_agents.get(leased_agent_id).cloned() else {
            // The receipt is stored before the provider gets the steer, and leased agent ids are
            // never reused: without a receipt this steer never reached the provider, and a late
            // request for it finds no agent. The retained lease proves whose question this is.
            let retained_lease = self
                .retained_leased_agent_caller(leased_agent_id)?
                .map(|retained| retained.execution_lease_id);
            if retained_lease.as_deref() != Some(execution_lease_id) {
                return Err(DaemonError::LeasedAgentNotFound {
                    leased_agent_id: leased_agent_id.to_string(),
                });
            }
            return Ok(leased_prompt_steer_receipt_projection(
                &LeasedPromptSteerReceipt {
                    steer_id: steer_id.to_string(),
                    target_home_prompt_id: target_home_prompt_id.to_string(),
                    worker_provider_run_id: worker_provider_run_id.to_string(),
                    execution_lease_id: execution_lease_id.to_string(),
                    phase: LeasedPromptSteerReceiptPhase::Rejected,
                },
            ));
        };
        if leased_agent.lease_id != execution_lease_id {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile leased prompt steer receipt",
                message: "requested execution lease does not match the leased worker".to_string(),
            });
        }
        if let Some(receipt) = self.worker_steer_receipt(leased_agent_id, steer_id) {
            if receipt.target_home_prompt_id != target_home_prompt_id
                || receipt.worker_provider_run_id != worker_provider_run_id
                || receipt.execution_lease_id != execution_lease_id
            {
                return Err(DaemonError::LocalTransport {
                    operation: "reconcile leased prompt steer receipt",
                    message: "existing worker receipt conflicts with the requested steer identity"
                        .to_string(),
                });
            }
            self.persist_worker_steer_receipt(leased_agent_id, receipt.clone())?;
            return Ok(leased_prompt_steer_receipt_projection(&receipt));
        }
        if leased_agent
            .applied_home_steer_ids
            .iter()
            .any(|applied| applied == steer_id)
        {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile leased prompt steer receipt",
                message: "legacy applied steer has no exact durable receipt; refusing to infer its outcome"
                    .to_string(),
            });
        }

        // This operation runs under the worker provider-run lane. Once this
        // tombstone is committed, a delayed original relay request with this
        // identity can only observe Rejected and cannot reach provider input.
        let receipt = LeasedPromptSteerReceipt {
            steer_id: steer_id.to_string(),
            target_home_prompt_id: target_home_prompt_id.to_string(),
            worker_provider_run_id: worker_provider_run_id.to_string(),
            execution_lease_id: execution_lease_id.to_string(),
            phase: LeasedPromptSteerReceiptPhase::Rejected,
        };
        self.persist_worker_steer_receipt(leased_agent_id, receipt.clone())?;
        Ok(leased_prompt_steer_receipt_projection(&receipt))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_leased_prompt(
        &mut self,
        leased_agent_id: &str,
        prompt: &str,
        attachments: Vec<RelayPromptAttachment>,
    ) -> Result<(String, crate::session::PromptSubmissionOutcome), DaemonError> {
        self.submit_leased_prompt_with_workflow_context(
            leased_agent_id,
            prompt,
            attachments,
            None,
            None,
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing submit_leased_prompt_with_workflow_context operation signature and explicit context arguments"
    )]
    pub fn submit_leased_prompt_with_workflow_context(
        &mut self,
        leased_agent_id: &str,
        prompt: &str,
        attachments: Vec<RelayPromptAttachment>,
        workflow_context: Option<RemoteWorkflowTurnContext>,
        git_context: Option<RemoteGitTurnContext>,
        required_mcps: Vec<RequiredRemoteMcp>,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
    ) -> Result<(String, crate::session::PromptSubmissionOutcome), DaemonError> {
        if let Some(replayed) =
            self.replay_active_leased_prompt_submission(leased_agent_id, git_context.as_ref())?
        {
            return Ok(replayed);
        }
        let prepared = self.prepare_leased_prompt_submission(
            leased_agent_id,
            prompt,
            "",
            attachments,
            workflow_context,
            git_context,
            required_mcps,
            remote_extension_manifest,
            Default::default(),
        )?;
        let provider_run_id = match &prepared.provider_run {
            PreparedLeasedProviderRun::Ready(provider_run_id) => provider_run_id.clone(),
            PreparedLeasedProviderRun::LaunchRequired(request) => {
                let run = self.app.launch_leased_provider(request.clone())?;
                run.id().to_string()
            }
        };
        self.finish_prepared_leased_prompt_submission(prepared, provider_run_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_leased_prompt_with_hidden_context(
        &mut self,
        leased_agent_id: &str,
        prompt: &str,
        hidden_system_context: &str,
    ) -> Result<(String, crate::session::PromptSubmissionOutcome), DaemonError> {
        let prepared = self.prepare_leased_prompt_submission(
            leased_agent_id,
            prompt,
            hidden_system_context,
            Vec::new(),
            None,
            None,
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            Default::default(),
        )?;
        let provider_run_id = match &prepared.provider_run {
            PreparedLeasedProviderRun::Ready(provider_run_id) => provider_run_id.clone(),
            PreparedLeasedProviderRun::LaunchRequired(request) => self
                .app
                .launch_leased_provider(request.clone())?
                .id()
                .to_string(),
        };
        self.finish_prepared_leased_prompt_submission(prepared, provider_run_id)
    }

    pub fn replay_active_leased_prompt_submission(
        &mut self,
        leased_agent_id: &str,
        git_context: Option<&RemoteGitTurnContext>,
    ) -> Result<Option<(String, PromptSubmissionOutcome)>, DaemonError> {
        let Some(home_prompt_id) = git_context.map(|context| context.home_prompt_id.as_str())
        else {
            return Ok(None);
        };
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        if leased_agent.active_home_prompt_id.as_deref() != Some(home_prompt_id) {
            return Ok(None);
        }
        let active_prompt = self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "replay active leased prompt submission",
                message: format!(
                    "leased agent `{leased_agent_id}` remembers home prompt `{home_prompt_id}` but has no active backing prompt"
                ),
            })?;
        let provider_run = self
            .app
            .providers
            .get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .ok_or_else(|| DaemonError::NoActiveProviderRun {
                session_id: leased_agent.backing_session_id.clone(),
            })?;
        if provider_run.state() == crate::provider::ProviderRunState::Ended {
            return Err(DaemonError::NoActiveProviderRun {
                session_id: leased_agent.backing_session_id,
            });
        }
        Ok(Some((
            provider_run.id().to_string(),
            PromptSubmissionOutcome::Started {
                prompt: active_prompt,
            },
        )))
    }

    /// MP-08 / MP-10: a fresh receipt for an already active home prompt
    /// accepts the replayed worker submission and binds its accounting prompt.
    pub fn replay_and_accept_leased_prompt(
        &mut self,
        leased_agent_id: &str,
        git_context: Option<&RemoteGitTurnContext>,
        new_receipt: bool,
    ) -> Result<Option<(String, PromptSubmissionOutcome)>, DaemonError> {
        let replayed = self.replay_active_leased_prompt_submission(leased_agent_id, git_context)?;
        if let (true, Some(context), Some((worker_provider_run_id, outcome))) =
            (new_receipt, git_context, replayed.as_ref())
        {
            let (PromptSubmissionOutcome::Started { prompt }
            | PromptSubmissionOutcome::Queued { prompt }) = outcome;
            self.begin_leased_prompt_receipt(leased_agent_id, &context.home_prompt_id)?;
            let mut record = self
                .app
                .worker_prompt_receipts
                .get(leased_agent_id, &context.home_prompt_id)
                .cloned()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "accept replayed leased prompt",
                    message: "worker prompt admission receipt is missing".to_string(),
                })?;
            record.receipt.phase = WorkerPromptReceiptPhase::Accepted;
            record.receipt.worker_provider_run_id = Some(worker_provider_run_id.clone());
            record.backing_prompt_id = Some(prompt.id().to_string());
            self.app.worker_prompt_receipts.persist(record)?;
        }
        Ok(replayed)
    }

    /// The worker refuses a leased prompt whose account cannot start work here
    /// definitively, before any launch or receipt fence, so the home fails the
    /// prompt with the reason instead of reconciling an uncertain delivery.
    pub fn require_leased_prompt_account(&self, leased_agent_id: &str) -> Result<(), DaemonError> {
        let leased_agent = self.app.leased_agents.get(leased_agent_id).ok_or_else(|| {
            DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            }
        })?;
        let backing_agent = self.app.agents.get_agent(&leased_agent.backing_agent_id)?;
        if self
            .app
            .reusable_leased_claude_run_for_agent(&leased_agent.backing_session_id, &backing_agent)?
            .is_some()
        {
            return Ok(());
        }
        self.app
            .provider_account_profiles
            .require_agent_authenticated(
                &self
                    .app
                    .provider_account_authority_owner_for_agent(&backing_agent)?,
                &backing_agent,
                crate::transport::relay_peer::ADMIT_LEASED_PROMPT_ACCOUNT_OPERATION,
            )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing prepare_leased_prompt_submission operation signature and explicit context arguments"
    )]
    pub fn prepare_leased_prompt_submission(
        &mut self,
        leased_agent_id: &str,
        prompt: &str,
        hidden_system_context: &str,
        attachments: Vec<RelayPromptAttachment>,
        workflow_context: Option<RemoteWorkflowTurnContext>,
        git_context: Option<RemoteGitTurnContext>,
        required_mcps: Vec<RequiredRemoteMcp>,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
        native_skill_selections: crate::transport::relay_peer::LeasedNativeSkills,
    ) -> Result<PreparedLeasedPromptSubmission, DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        let hidden_system_context = hidden_system_context.to_string();
        self.ensure_required_remote_mcps_available(&leased_agent, &required_mcps)?;
        if let Some(mode) = git_context
            .as_ref()
            .and_then(|context| context.workspace_live_sync_mode)
        {
            let backing_session = self
                .app
                .sessions
                .get_session(&leased_agent.backing_session_id)?;
            if backing_session.workspace_live_sync_mode() != Some(mode) {
                self.app
                    .sessions
                    .write()
                    .set_workspace_live_sync_mode(&leased_agent.backing_session_id, mode)?;
            }
        }
        let provider_run = match self.prepare_leased_provider_run_matches_mcps(
            &leased_agent,
            &required_mcps,
            &remote_extension_manifest,
        )? {
            LeasedProviderRunMatch::Ready(provider_run_id) => {
                self.app.mark_leased_provider_run(&provider_run_id);
                PreparedLeasedProviderRun::Ready(provider_run_id)
            }
            LeasedProviderRunMatch::LaunchRequired(request) => {
                PreparedLeasedProviderRun::LaunchRequired(request)
            }
        };
        // Only for a prompt this worker takes: the home sends a refused one again.
        let materialized =
            self.materialize_leased_prompt_attachments(&leased_agent, attachments)?;
        Ok(PreparedLeasedPromptSubmission {
            leased_agent,
            prompt: prompt.to_string(),
            hidden_system_context,
            materialized_attachments: materialized.attachments,
            staged_attachments: crate::prompt_attachment_storage::StagedPromptAttachmentGuard::new(
                materialized.created_files,
            ),
            workflow_context,
            git_context,
            native_skill_selections,
            provider_run,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn finish_prepared_leased_prompt_submission(
        &mut self,
        prepared: PreparedLeasedPromptSubmission,
        provider_run_id: String,
    ) -> Result<(String, PromptSubmissionOutcome), DaemonError> {
        let (run, outcome, dispatch) = self
            .finish_prepared_leased_prompt_submission_holding_dispatch(prepared, provider_run_id)?;
        crate::app::KernelAgentService::new(self.app).finish_compat_prompt_dispatch(dispatch)?;
        Ok((run, outcome))
    }

    pub fn finish_prepared_leased_prompt_submission_holding_dispatch(
        &mut self,
        prepared: PreparedLeasedPromptSubmission,
        provider_run_id: String,
    ) -> Result<
        (
            String,
            PromptSubmissionOutcome,
            Option<crate::app::KernelPromptDispatch>,
        ),
        DaemonError,
    > {
        let PreparedLeasedPromptSubmission {
            leased_agent,
            prompt,
            hidden_system_context,
            materialized_attachments,
            mut staged_attachments,
            workflow_context,
            git_context,
            native_skill_selections,
            provider_run: _,
        } = prepared;
        let home_prompt_id = git_context
            .as_ref()
            .map(|context| context.home_prompt_id.clone());
        // MP-08 / MP-10 / MP-11: authenticated home origin is execution policy,
        // not merely Git observation metadata. Preserve it before admission.
        let prompt_origin = git_context
            .as_ref()
            .and_then(|context| context.prompt_origin)
            .unwrap_or_default();
        let skill_context = home_prompt_id.as_ref().and_then(|home_prompt_id| {
            let session = self
                .app
                .sessions
                .get_session(&leased_agent.backing_session_id)
                .ok()?;
            let mut context = self.leased_workspace_live_sync_context_for_provider_run(
                &provider_run_id,
                crate::io::WorkspaceIdentity::local(session.worktree_id()),
            )?;
            context.home_prompt_id = Some(home_prompt_id.clone());
            Some(context)
        });
        let must_wait_for_capacity = self.leased_turn_must_wait_for_capacity();
        let (outcome, dispatch) = crate::app::KernelAgentService::new(self.app)
            .submit_prompt_holding_dispatch(
                &leased_agent.backing_session_id,
                &leased_agent.backing_attachment_id,
                Some(&leased_agent.backing_agent_id),
                &prompt,
                &hidden_system_context,
                prompt_origin,
                materialized_attachments,
                native_skill_selections,
                skill_context,
            )?;
        staged_attachments.commit();
        if home_prompt_id
            .as_deref()
            .is_some_and(|id| id.starts_with(super::TURN_REPEAT_PREFIX))
        {
            if let Err(error) = self.app.agents.forget_repeated_request_durably(
                &self.app.durable_state_store(),
                &leased_agent.backing_agent_id,
                &prompt,
            ) {
                crate::logging::warn_with_fields(
                    "daemon.prompt_delivery",
                    "failed to clear the note of a request its home sends again",
                    serde_json::json!({
                        "leased_agent_id": leased_agent.id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        let held_for_capacity = must_wait_for_capacity && dispatch.is_some();
        let dispatch = match dispatch {
            Some(dispatch) if held_for_capacity => {
                self.hold_leased_turn_for_capacity(&leased_agent.id, dispatch, git_context);
                None
            }
            dispatch => {
                if let Some(git_context) = git_context {
                    self.observe_leased_git_before(&leased_agent, &provider_run_id, git_context);
                }
                dispatch
            }
        };
        crate::app::KernelSessionReadService::new(self.app)
            .session_snapshot(&leased_agent.backing_session_id)?;
        let started = matches!(outcome, PromptSubmissionOutcome::Started { .. });
        let accepted_prompt = match &outcome {
            PromptSubmissionOutcome::Started { prompt }
            | PromptSubmissionOutcome::Queued { prompt } => prompt,
        };
        if let Some(mut receipt) = home_prompt_id.as_deref().and_then(|home| {
            self.app
                .worker_prompt_receipts
                .get(&leased_agent.id, home)
                .cloned()
        }) {
            // Accepted together with its worker prompt: from here on the turn runs, also in the
            // program a hot reload hands it to, and the home learns it from this receipt alone.
            receipt.backing_prompt_id = Some(accepted_prompt.id().to_string());
            receipt.receipt.worker_provider_run_id = Some(provider_run_id.clone());
            receipt.receipt.phase = WorkerPromptReceiptPhase::Accepted;
            self.app.worker_prompt_receipts.persist(receipt)?;
        }
        let backing_active = self.app.prompt_owner_active_prompt_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )?;
        let current_submission_was_promoted = backing_active.as_ref().is_some_and(|active| {
            active.created_at_ms() == accepted_prompt.created_at_ms()
                && active.prompt() == accepted_prompt.prompt()
                && active.hidden_system_context() == accepted_prompt.hidden_system_context()
                && active.attachments() == accepted_prompt.attachments()
        });
        if started && !held_for_capacity {
            crate::transport::flow_control::note_prompt_started(self.app, &provider_run_id);
        }
        if started
            || leased_agent.active_home_prompt_id.is_none()
            || backing_active.is_none()
            || current_submission_was_promoted
        {
            if let Some(agent) = self.app.leased_agents.get_mut(&leased_agent.id) {
                if agent.active_home_prompt_id.as_deref() != home_prompt_id.as_deref() {
                    agent.applied_home_steer_ids.clear();
                    agent.replayable_completion = None;
                }
                agent.active_home_prompt_id = home_prompt_id.clone();
                agent.active_home_prompt_started_at_ms = Some(accepted_prompt.created_at_ms());
                agent.active_home_prompt_promoted_at_ms = None;
            }
        }
        // The home kernel binds this provider run only when it processes the
        // submit acknowledgement, and it drops run snapshots that arrive
        // earlier. Clear the marker so the home's first drain after the ACK
        // carries the run even if the run never changes state again.
        if let Some(agent) = self.app.leased_agents.get_mut(&leased_agent.id) {
            agent.projected_provider_run = None;
        }
        if let Some(context) = workflow_context {
            let binding_home_prompt_id = home_prompt_id
                .clone()
                .unwrap_or_else(|| accepted_prompt.id().to_string());
            // The home kernel may allocate the same prompt id independently
            // for multiple leases.  The worker prompt id is allocated by this
            // kernel and is therefore the identity of this binding.  Keeping
            // the home id in the value preserves the context without allowing
            // one lease to overwrite another lease's queued turn.
            let binding_key = accepted_prompt.id().to_string();
            self.app.leased_workflow_turns.insert(
                binding_key,
                LeasedWorkflowTurnBinding {
                    leased_agent_id: leased_agent.id.clone(),
                    provider_run_id: provider_run_id.clone(),
                    home_prompt_id: binding_home_prompt_id,
                    backing_prompt_id: accepted_prompt.id().to_string(),
                    context,
                },
            );
        }
        Ok((provider_run_id, outcome, dispatch))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing prepare_leased_prompt_steer operation signature and explicit context arguments"
    )]
    pub fn prepare_leased_prompt_steer(
        &mut self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        prompt: &str,
        hidden_system_context: &str,
        attachments: Vec<RelayPromptAttachment>,
    ) -> Result<(String, Option<crate::app::KernelPromptDispatch>), DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        if leased_agent.active_home_prompt_id.as_deref() != Some(target_home_prompt_id) {
            // Outside steering can submit a new prompt after a proven non-delivery.
            // A recorded attempt (including an unresolved one) keeps its existing error.
            if self
                .worker_steer_receipt(leased_agent_id, steer_id)
                .is_none()
                && !leased_agent
                    .applied_home_steer_ids
                    .iter()
                    .any(|id| id == steer_id)
            {
                return Err(DaemonError::NoActivePrompt {
                    session_id: leased_agent.backing_session_id.clone(),
                });
            }
            return Err(DaemonError::LocalTransport {
                operation: "steer leased prompt",
                message: format!(
                    "leased agent `{leased_agent_id}` is running home prompt {:?}, not `{target_home_prompt_id}`",
                    leased_agent.active_home_prompt_id
                ),
            });
        }
        let provider_run = self
            .app
            .providers
            .get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .ok_or_else(|| DaemonError::NoActiveProviderRun {
                session_id: leased_agent.backing_session_id.clone(),
            })?;
        let mut provider_run_id = provider_run.id().to_string();
        let mut provider_run_state = provider_run.state();
        if !matches!(
            provider_run_state,
            crate::provider::ProviderRunState::Starting
                | crate::provider::ProviderRunState::Running
        ) {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id,
                state: provider_run_state,
                operation: "steer leased prompt",
            });
        }
        if let Some(receipt) = self.worker_steer_receipt(leased_agent_id, steer_id) {
            if receipt.target_home_prompt_id != target_home_prompt_id
                || receipt.worker_provider_run_id != provider_run_id
                || receipt.execution_lease_id != leased_agent.lease_id
            {
                return Err(DaemonError::LocalTransport {
                    operation: "steer leased prompt",
                    message: "steer ID already has a receipt for a different worker prompt, run, or lease".to_string(),
                });
            }
            return match receipt.phase {
                LeasedPromptSteerReceiptPhase::Accepted => Ok((provider_run_id, None)),
                LeasedPromptSteerReceiptPhase::Dispatching => Err(DaemonError::LocalTransport {
                    operation: "steer leased prompt",
                    message: format!(
                        "steer `{steer_id}` has an unresolved dispatch receipt; it will not be replayed"
                    ),
                }),
                LeasedPromptSteerReceiptPhase::Rejected => Err(DaemonError::LocalTransport {
                    operation: "steer leased prompt",
                    message: format!("steer `{steer_id}` was already rejected by this worker"),
                }),
            };
        }
        if leased_agent
            .applied_home_steer_ids
            .iter()
            .any(|applied| applied == steer_id)
        {
            return Err(DaemonError::LocalTransport {
                operation: "steer leased prompt",
                message: format!(
                    "steer `{steer_id}` is marked applied without an exact durable receipt; it will not be replayed"
                ),
            });
        }
        let materialized =
            self.materialize_leased_prompt_attachments(&leased_agent, attachments)?;
        let materialized_attachments = materialized.attachments;
        let mut staged_attachments =
            crate::prompt_attachment_storage::StagedPromptAttachmentGuard::new(
                materialized.created_files,
            );
        let active_prompt = self.app.prompt_owner_active_prompt_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )?;
        let active_prompt = match active_prompt {
            Some(active_prompt) => active_prompt,
            None => {
                // An accepted leased turn whose backing provider run is still `Starting` (or
                // waiting for queue promotion once ready) sits in the backing prompt queue.
                // Ride the steer with that queued turn — identical to capacity-held turns — so
                // it is delivered by the run-ready promotion event with zero wait or timeout.
                let expected_backing_prompt_id = self
                    .app
                    .worker_prompt_receipts
                    .get(leased_agent_id, target_home_prompt_id)
                    .and_then(|record| record.backing_prompt_id.clone());
                let queued_match = self
                    .app
                    .prompt_owner_peek_next_queued_prompt(
                        &leased_agent.backing_session_id,
                        &leased_agent.backing_agent_id,
                    )?
                    .filter(|queued| {
                        expected_backing_prompt_id
                            .as_deref()
                            .is_some_and(|expected| queued.id() == expected)
                            || leased_agent
                                .active_home_prompt_started_at_ms
                                .is_some_and(|started_at| queued.created_at_ms() == started_at)
                    });
                if let Some(queued_prompt) = queued_match {
                    let backing_session = self
                        .app
                        .sessions
                        .get_session(&leased_agent.backing_session_id)?;
                    let caller = self.app.leased_agent_callers.get(leased_agent_id).cloned();
                    // Keep the receipt in `Dispatching` (never `Accepted`) while the turn sits in
                    // the backing queue: only actual provider dispatch after promotion may mark it
                    // `Accepted`. Failed start / cancellation transitions it to `Rejected`, and a
                    // cold worker restart without handover reports `AdmissionRejected(Interrupted)`.
                    let receipt = LeasedPromptSteerReceipt {
                        steer_id: steer_id.to_string(),
                        target_home_prompt_id: target_home_prompt_id.to_string(),
                        worker_provider_run_id: provider_run_id.clone(),
                        execution_lease_id: leased_agent.lease_id.clone(),
                        phase: LeasedPromptSteerReceiptPhase::Dispatching,
                    };
                    let mut persisted_record = None;
                    let appended = self
                        .app
                        .prompt_state_owner
                        .append_steer_to_queued_prompt_with(
                            &backing_session,
                            &leased_agent.backing_agent_id,
                            queued_prompt.id(),
                            prompt,
                            hidden_system_context,
                            materialized_attachments.clone(),
                            || {
                                let record =
                                    crate::durable_state::worker_steer_receipts::WorkerSteerReceiptRecord {
                                        leased_agent_id: leased_agent_id.to_string(),
                                        receipt: receipt.clone(),
                                        caller: caller.clone(),
                                    };
                                persisted_record =
                                    Some(self.app.worker_steer_receipts.persist(record)?);
                                Ok(())
                            },
                        )?;
                    if appended.is_some() {
                        // The attachments are now referenced by the queued prompt in durable state.
                        staged_attachments.commit();
                        if let Some(record) = persisted_record {
                            if let Some(agent) = self.app.leased_agents.get_mut(leased_agent_id) {
                                if let Some(existing) = agent
                                    .home_steer_receipts
                                    .iter_mut()
                                    .find(|existing| existing.steer_id == record.receipt.steer_id)
                                {
                                    *existing = record.receipt;
                                } else {
                                    agent.home_steer_receipts.push(record.receipt);
                                }
                            }
                        }
                        self.app
                            .leased_queued_steers
                            .entry(queued_prompt.id().to_string())
                            .or_default()
                            .push(crate::execution_lease::QueuedLeasedPromptSteer {
                                leased_agent_id: leased_agent_id.to_string(),
                                backing_prompt_id: queued_prompt.id().to_string(),
                                backing_prompt_created_at_ms: queued_prompt.created_at_ms(),
                                steer_id: steer_id.to_string(),
                                target_home_prompt_id: target_home_prompt_id.to_string(),
                                worker_provider_run_id: provider_run_id,
                            });
                        self.app.mirror_prompt_owner_agent_state(
                            &leased_agent.backing_session_id,
                            &leased_agent.backing_agent_id,
                        )?;
                        // Return a non-pre-admission transport error so the home records the steer
                        // as `uncertain` and reconciles against the worker's durable receipt once
                        // the queued turn is dispatched, stopped, failed, or restarted.
                        return Err(DaemonError::LocalTransport {
                            operation: "steer leased prompt",
                            message: format!(
                                "steer `{steer_id}` is queued with starting leased turn; waiting for provider dispatch"
                            ),
                        });
                    }
                }
                // Queue promotion may have raced ahead of either the queue peek or the append lock:
                // refresh the provider run (which can now be `Running` or a replacement run) and
                // re-check the active turn before deciding whether to steer or reject.
                let refreshed_run = self
                    .app
                    .providers
                    .get_run_for_agent(
                        &leased_agent.backing_session_id,
                        &leased_agent.backing_agent_id,
                    )
                    .ok_or_else(|| DaemonError::NoActiveProviderRun {
                        session_id: leased_agent.backing_session_id.clone(),
                    })?;
                provider_run_id = refreshed_run.id().to_string();
                provider_run_state = refreshed_run.state();
                if let Some(promoted_active) = self.app.prompt_owner_active_prompt_for_agent(
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_agent_id,
                )? {
                    promoted_active
                } else if provider_run_state != crate::provider::ProviderRunState::Running {
                    return Err(DaemonError::InvalidProviderRunState {
                        provider_run_id,
                        state: provider_run_state,
                        operation: "steer leased prompt",
                    });
                } else {
                    return Err(DaemonError::NoActivePrompt {
                        session_id: leased_agent.backing_session_id.clone(),
                    });
                }
            }
        };
        if provider_run_state != crate::provider::ProviderRunState::Running {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id,
                state: provider_run_state,
                operation: "steer leased prompt",
            });
        }
        if self.leased_turn_is_waiting_for_capacity(leased_agent_id) {
            // The steer rides with the held turn, so it is accepted now. Persist
            // its exact receipt first so retries and receipt queries see that
            // outcome instead of a bare applied marker.
            self.persist_worker_steer_receipt(
                leased_agent_id,
                LeasedPromptSteerReceipt {
                    steer_id: steer_id.to_string(),
                    target_home_prompt_id: target_home_prompt_id.to_string(),
                    worker_provider_run_id: provider_run_id.clone(),
                    execution_lease_id: leased_agent.lease_id.clone(),
                    phase: LeasedPromptSteerReceiptPhase::Accepted,
                },
            )?;
            staged_attachments.commit();
            self.add_steer_to_held_turn(
                leased_agent_id,
                prompt,
                hidden_system_context,
                materialized_attachments,
            );
            if let Some(agent) = self.app.leased_agents.get_mut(leased_agent_id) {
                agent.applied_home_steer_ids.push(steer_id.to_string());
            }
            return Ok((provider_run_id, None));
        }
        staged_attachments.commit();
        Ok((
            provider_run_id.clone(),
            Some(crate::app::KernelPromptDispatch {
                session_id: leased_agent.backing_session_id,
                provider_run_id,
                agent_id: leased_agent.backing_agent_id,
                prompt_id: format!("leased-steer:{steer_id}"),
                target_active_prompt_id: Some(active_prompt.id().to_string()),
                source_attachment_id: leased_agent.backing_attachment_id,
                prompt: prompt.to_string(),
                hidden_system_context: hidden_system_context.to_string(),
                attachments: materialized_attachments,
                prompt_origin: crate::session::PromptOrigin::Chariox,
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                steering: true,
            }),
        ))
    }

    pub fn reserve_leased_prompt_steer(
        &mut self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        if leased_agent.active_home_prompt_id.as_deref() != Some(target_home_prompt_id) {
            return Err(DaemonError::LocalTransport {
                operation: "steer leased prompt",
                message: format!(
                    "leased agent `{leased_agent_id}` is running home prompt {:?}, not `{target_home_prompt_id}`",
                    leased_agent.active_home_prompt_id
                ),
            });
        }
        if let Some(receipt) = self.worker_steer_receipt(leased_agent_id, steer_id) {
            if receipt.target_home_prompt_id != target_home_prompt_id
                || receipt.worker_provider_run_id != worker_provider_run_id
                || receipt.execution_lease_id != leased_agent.lease_id
            {
                return Err(DaemonError::LocalTransport {
                    operation: "steer leased prompt",
                    message: "steer ID already has a receipt for a different worker prompt, run, or lease".to_string(),
                });
            }
            return Ok(false);
        }
        if leased_agent
            .applied_home_steer_ids
            .iter()
            .any(|applied| applied == steer_id)
        {
            return Err(DaemonError::LocalTransport {
                operation: "steer leased prompt",
                message: format!(
                    "steer `{steer_id}` is marked applied without an exact durable receipt"
                ),
            });
        }
        self.persist_worker_steer_receipt(
            leased_agent_id,
            LeasedPromptSteerReceipt {
                steer_id: steer_id.to_string(),
                target_home_prompt_id: target_home_prompt_id.to_string(),
                worker_provider_run_id: worker_provider_run_id.to_string(),
                execution_lease_id: leased_agent.lease_id.clone(),
                phase: LeasedPromptSteerReceiptPhase::Dispatching,
            },
        )?;
        self.app
            .leased_agents
            .get_mut(leased_agent_id)
            .expect("leased agent was checked above")
            .applied_home_steer_ids
            .push(steer_id.to_string());
        Ok(true)
    }

    pub fn mark_leased_prompt_steer_accepted(
        &mut self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        self.update_leased_prompt_steer_receipt(
            leased_agent_id,
            steer_id,
            target_home_prompt_id,
            worker_provider_run_id,
            LeasedPromptSteerReceiptPhase::Accepted,
        )
    }

    pub fn mark_leased_prompt_steer_rejected(
        &mut self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let Some(leased_agent) = self.app.leased_agents.get(leased_agent_id).cloned() else {
            return Ok(false);
        };
        if self
            .worker_steer_receipt(leased_agent_id, steer_id)
            .is_some()
        {
            // A caller without a dispatch-specific proof must never turn an
            // existing in-flight or accepted receipt into a rejection.
            return Ok(false);
        }
        if leased_agent
            .applied_home_steer_ids
            .iter()
            .any(|applied| applied == steer_id)
        {
            return Ok(false);
        }
        self.persist_worker_steer_receipt(
            leased_agent_id,
            LeasedPromptSteerReceipt {
                steer_id: steer_id.to_string(),
                target_home_prompt_id: target_home_prompt_id.to_string(),
                worker_provider_run_id: worker_provider_run_id.to_string(),
                execution_lease_id: leased_agent.lease_id,
                phase: LeasedPromptSteerReceiptPhase::Rejected,
            },
        )?;
        Ok(true)
    }

    pub fn mark_leased_prompt_steer_definitely_not_accepted(
        &mut self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let Some(leased_agent) = self.app.leased_agents.get(leased_agent_id).cloned() else {
            return Ok(false);
        };
        let lease_id = leased_agent.lease_id.clone();
        let receipt = self.worker_steer_receipt(leased_agent_id, steer_id);
        if let Some(receipt) = receipt {
            if receipt.target_home_prompt_id != target_home_prompt_id
                || receipt.worker_provider_run_id != worker_provider_run_id
                || receipt.execution_lease_id != lease_id
            {
                return Ok(false);
            }
            return match receipt.phase {
                LeasedPromptSteerReceiptPhase::Rejected => Ok(true),
                LeasedPromptSteerReceiptPhase::Accepted => Ok(false),
                LeasedPromptSteerReceiptPhase::Dispatching => {
                    self.update_leased_prompt_steer_receipt(
                        leased_agent_id,
                        steer_id,
                        target_home_prompt_id,
                        worker_provider_run_id,
                        LeasedPromptSteerReceiptPhase::Rejected,
                    )?;
                    Ok(true)
                }
            };
        }
        if leased_agent
            .applied_home_steer_ids
            .iter()
            .any(|applied| applied == steer_id)
        {
            return Ok(false);
        }
        self.persist_worker_steer_receipt(
            leased_agent_id,
            LeasedPromptSteerReceipt {
                steer_id: steer_id.to_string(),
                target_home_prompt_id: target_home_prompt_id.to_string(),
                worker_provider_run_id: worker_provider_run_id.to_string(),
                execution_lease_id: lease_id,
                phase: LeasedPromptSteerReceiptPhase::Rejected,
            },
        )?;
        Ok(true)
    }

    /// Settles all `Dispatching` steers attached to a queued backing prompt once
    /// that prompt is actually dispatched to the provider (`accepted = true`)
    /// or dropped/cancelled/failed before dispatch (`accepted = false`).
    pub fn settle_queued_leased_prompt_steers(
        &mut self,
        backing_prompt_id: &str,
        accepted: bool,
    ) -> Result<(), DaemonError> {
        let Some(steers) = self.app.leased_queued_steers.remove(backing_prompt_id) else {
            return Ok(());
        };
        for steer in steers {
            if accepted {
                self.mark_leased_prompt_steer_accepted(
                    &steer.leased_agent_id,
                    &steer.steer_id,
                    &steer.target_home_prompt_id,
                    &steer.worker_provider_run_id,
                )?;
                if let Some(agent) = self.app.leased_agents.get_mut(&steer.leased_agent_id) {
                    if !agent
                        .applied_home_steer_ids
                        .iter()
                        .any(|applied| applied == &steer.steer_id)
                    {
                        agent.applied_home_steer_ids.push(steer.steer_id);
                    }
                }
            } else {
                let _ = self.mark_leased_prompt_steer_definitely_not_accepted(
                    &steer.leased_agent_id,
                    &steer.steer_id,
                    &steer.target_home_prompt_id,
                    &steer.worker_provider_run_id,
                )?;
            }
        }
        Ok(())
    }

    /// Settles queued steers for the leased backing agent whose promoted prompt
    /// just finished dispatch (matching either the original queue id or its
    /// preserved `created_at_ms` when activation allocated a fresh mirror id).
    pub fn settle_queued_leased_prompt_steers_for_backing_agent(
        &mut self,
        backing_session_id: &str,
        backing_agent_id: &str,
        prompt_id: &str,
        prompt_created_at_ms: Option<u64>,
        accepted: bool,
    ) -> Result<(), DaemonError> {
        if self.app.leased_queued_steers.is_empty() {
            return Ok(());
        }
        let Some(leased_agent_id) = self
            .app
            .leased_agents
            .values()
            .find(|leased| {
                leased.backing_session_id == backing_session_id
                    && leased.backing_agent_id == backing_agent_id
            })
            .map(|leased| leased.id.clone())
        else {
            return Ok(());
        };
        let keys: Vec<String> = self
            .app
            .leased_queued_steers
            .iter()
            .filter_map(|(key, steers)| {
                let matches_agent = steers
                    .iter()
                    .any(|steer| steer.leased_agent_id == leased_agent_id);
                let matches_prompt = key == prompt_id
                    || prompt_created_at_ms.is_some_and(|created_at_ms| {
                        steers
                            .iter()
                            .any(|steer| steer.backing_prompt_created_at_ms == created_at_ms)
                    });
                (matches_agent && matches_prompt).then(|| key.clone())
            })
            .collect();
        for key in keys {
            self.settle_queued_leased_prompt_steers(&key, accepted)?;
        }
        Ok(())
    }

    /// Rejects all un-dispatched queued steers owned by `leased_agent_id`
    /// before tearing down the leased agent.
    pub fn reject_queued_leased_prompt_steers_for_agent(
        &mut self,
        leased_agent_id: &str,
    ) -> Result<(), DaemonError> {
        if self.app.leased_queued_steers.is_empty() {
            return Ok(());
        }
        let keys: Vec<String> = self
            .app
            .leased_queued_steers
            .iter()
            .filter(|(_, steers)| {
                steers
                    .iter()
                    .any(|steer| steer.leased_agent_id == leased_agent_id)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            self.settle_queued_leased_prompt_steers(&key, false)?;
        }
        Ok(())
    }

    fn update_leased_prompt_steer_receipt(
        &mut self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
        phase: LeasedPromptSteerReceiptPhase,
    ) -> Result<(), DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        let lease_id = leased_agent.lease_id.clone();
        let mut receipt = self
            .worker_steer_receipt(leased_agent_id, steer_id)
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "settle leased prompt steer",
                message: format!("steer `{steer_id}` has no durable dispatch receipt"),
            })?;
        if receipt.target_home_prompt_id != target_home_prompt_id
            || receipt.worker_provider_run_id != worker_provider_run_id
            || receipt.execution_lease_id != lease_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "settle leased prompt steer",
                message: "steer receipt identity changed before settlement".to_string(),
            });
        }
        if receipt.phase != LeasedPromptSteerReceiptPhase::Dispatching && receipt.phase != phase {
            return Err(DaemonError::LocalTransport {
                operation: "settle leased prompt steer",
                message: "steer receipt already settled with a different outcome".to_string(),
            });
        }
        receipt.phase = phase;
        self.persist_worker_steer_receipt(leased_agent_id, receipt)
    }

    fn cancelled_leased_prompt_provider_run_id(
        &self,
        leased_agent: &LeasedAgent,
        active_prompt: &crate::session::PromptQueueItem,
    ) -> Option<String> {
        if active_prompt.status() != crate::session::PromptStatus::Cancelling
            || leased_agent.active_home_prompt_started_at_ms != Some(active_prompt.created_at_ms())
        {
            return None;
        }
        let home_prompt_id = leased_agent.active_home_prompt_id.as_deref()?;
        let record = self
            .app
            .worker_prompt_receipts
            .get(&leased_agent.id, home_prompt_id)?;
        if record.receipt.execution_lease_id != leased_agent.lease_id
            || record.receipt.phase != WorkerPromptReceiptPhase::Accepted
        {
            return None;
        }
        let run_id = record.receipt.worker_provider_run_id.as_deref()?;
        let run = self.app.providers.get_run(run_id).ok()?;
        (run.session_id() == leased_agent.backing_session_id
            && run.agent_instance_id() == Some(leased_agent.backing_agent_id.as_str())
            && run.state() == crate::provider::ProviderRunState::Ended)
            .then(|| run_id.to_string())
    }

    /// Completes the leased agent's prompt only when the request names the exact
    /// home prompt and worker provider run that are still current. A late or
    /// repeated completion of an earlier prompt changes nothing; the same prompt
    /// on another provider run is refused as a run change, not as a settled prompt.
    pub fn complete_leased_prompt(
        &mut self,
        leased_agent_id: &str,
        expected_home_prompt_id: &str,
        expected_worker_provider_run_id: &str,
    ) -> Result<crate::session::PromptCompletion, DaemonError> {
        let not_current = |reason: &'static str| DaemonError::LeasedPromptNotCurrent {
            leased_agent_id: leased_agent_id.to_string(),
            home_prompt_id: expected_home_prompt_id.to_string(),
            worker_provider_run_id: expected_worker_provider_run_id.to_string(),
            reason,
        };
        if expected_home_prompt_id.is_empty() || expected_worker_provider_run_id.is_empty() {
            return Err(not_current(
                "completion requires an exact home prompt and worker provider run",
            ));
        }
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        let active_prompt = self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .ok_or_else(|| not_current("that prompt already finished on the worker"))?;
        if leased_agent.active_home_prompt_id.as_deref() != Some(expected_home_prompt_id)
            || leased_agent.active_home_prompt_started_at_ms != Some(active_prompt.created_at_ms())
        {
            return Err(not_current("the worker is running another prompt"));
        }
        // The same home prompt is still running here, on another provider run (a relaunch the
        // home has not followed yet). That is not a settled prompt, so the home must not read it as one.
        if self
            .leased_completion_provider_run_id(&leased_agent)?
            .as_deref()
            != Some(expected_worker_provider_run_id)
        {
            return Err(DaemonError::LeasedPromptRunChanged {
                leased_agent_id: leased_agent_id.to_string(),
                home_prompt_id: expected_home_prompt_id.to_string(),
                worker_provider_run_id: expected_worker_provider_run_id.to_string(),
            });
        }
        self.settle_leased_prompt(leased_agent_id)
    }

    /// The provider run a completion of this leased agent's active prompt belongs
    /// to. Cancellation retires the process before prompt settlement, so the exact
    /// admitted execution identity is kept for the ordinary leased projection to
    /// deliver to the home kernel.
    fn leased_completion_provider_run_id(
        &mut self,
        leased_agent: &LeasedAgent,
    ) -> Result<Option<String>, DaemonError> {
        if let Some(run) = self.app.providers.get_run_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        ) {
            return Ok(Some(run.id().to_string()));
        }
        Ok(self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .and_then(|active| self.cancelled_leased_prompt_provider_run_id(leased_agent, &active)))
    }

    /// Settles whichever prompt is active on the leased agent, with no identity
    /// check; callers must have established that it is the prompt to complete.
    pub fn settle_leased_prompt(
        &mut self,
        leased_agent_id: &str,
    ) -> Result<crate::session::PromptCompletion, DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        let provider_run_id = self.leased_completion_provider_run_id(&leased_agent)?;
        let active_home_prompt_id = leased_agent.active_home_prompt_id.clone();
        let completion = self.app.complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            provider_run_id.as_deref(),
        )?;
        if let Some(active_home_prompt_id) = active_home_prompt_id {
            let binding_key = self
                .app
                .leased_workflow_turns
                .iter()
                .find(|(_, binding)| {
                    binding.leased_agent_id == leased_agent_id
                        && binding.home_prompt_id == active_home_prompt_id
                        && provider_run_id.as_deref().is_some_and(|provider_run_id| {
                            binding.provider_run_id == provider_run_id
                        })
                })
                .map(|(key, _)| key.clone());
            if let Some(binding_key) = binding_key {
                self.app.leased_workflow_turns.remove(&binding_key);
            }
        }
        self.admit_leased_turns_waiting_for_capacity();
        Ok(completion)
    }

    pub fn cancel_leased_prompt(
        &mut self,
        leased_agent_id: &str,
        expected_home_prompt_id: &str,
        expected_worker_provider_run_id: &str,
    ) -> Result<crate::session::PromptCancellation, DaemonError> {
        if expected_home_prompt_id.is_empty() || expected_worker_provider_run_id.is_empty() {
            return Err(DaemonError::LocalTransport {
                operation: "cancel leased prompt",
                message: "cancellation requires an exact home prompt and worker provider run"
                    .to_string(),
            });
        }
        let Some(leased_agent) = self.app.leased_agents.get(leased_agent_id).cloned() else {
            if let Some(turn) =
                self.find_finished_leased_turn_for_prompt(leased_agent_id, expected_home_prompt_id)?
            {
                if [
                    turn.admitted_provider_run_id.as_str(),
                    turn.final_provider_run_id.as_str(),
                ]
                .contains(&expected_worker_provider_run_id)
                {
                    return Err(DaemonError::NoActivePrompt {
                        session_id: turn.binding.backing_session_id,
                    });
                }
            }
            return Err(DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            });
        };
        // A relaunch keeps the home turn on a successor run. A home that has not heard of it, or
        // ended the turn before it could, still names the ended run.
        let stopped_run = self.run_a_stop_means(
            &leased_agent,
            expected_home_prompt_id,
            expected_worker_provider_run_id,
        );
        if let Some(cancellation) = self.stop_run_working_without_a_prompt(
            &leased_agent,
            expected_home_prompt_id,
            &stopped_run,
        )? {
            return Ok(cancellation);
        }
        if self.refuse_prompt_waiting_for_memory(&leased_agent, expected_home_prompt_id)? {
            return Err(DaemonError::NoActivePrompt {
                session_id: leased_agent.backing_session_id.clone(),
            });
        }
        if let Some(cancellation) =
            self.stop_queued_leased_prompt(&leased_agent, expected_home_prompt_id)?
        {
            return Ok(cancellation);
        }
        // Completion projection retires the active binding before the home can
        // receive it. A cancellation crossing that projection still names the
        // completed turn; acknowledge only its exact projected completion and
        // leave any successor untouched.
        if leased_agent
            .replayable_completion
            .as_ref()
            .is_some_and(|completion| {
                completion.home_prompt_id.as_deref() == Some(expected_home_prompt_id)
                    && [expected_worker_provider_run_id, &stopped_run]
                        .contains(&completion.provider_run_id.as_str())
                    && leased_agent.projected_completion_keys.contains(
                        &super::projection::leased_provider_run_completion_key(
                            &leased_agent,
                            &completion.provider_run_id,
                            &completion.message_id,
                        ),
                    )
            })
        {
            return Err(DaemonError::NoActivePrompt {
                session_id: leased_agent.backing_session_id.clone(),
            });
        }
        if leased_agent.active_home_prompt_id.as_deref() != Some(expected_home_prompt_id) {
            if self.leased_turn_is_certainly_over(&leased_agent, expected_home_prompt_id)? {
                return Err(DaemonError::NoActivePrompt {
                    session_id: leased_agent.backing_session_id.clone(),
                });
            }
            return Err(DaemonError::LocalTransport {
                operation: "cancel leased prompt",
                message: "active home prompt did not match the cancellation identity".to_string(),
            });
        }
        let active_prompt = self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: leased_agent.backing_session_id.clone(),
            })?;
        if leased_agent.active_home_prompt_started_at_ms != Some(active_prompt.created_at_ms())
            || !matches!(
                active_prompt.status(),
                crate::session::PromptStatus::Dispatching
                    | crate::session::PromptStatus::Running
                    | crate::session::PromptStatus::Cancelling
            )
        {
            return Err(DaemonError::LocalTransport {
                operation: "cancel leased prompt",
                message: "active worker prompt did not match the cancellation identity".to_string(),
            });
        }
        let provider_run_id = self
            .app
            .providers
            .get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .map(|run| run.id().to_string());
        // Cancellation may already have retired the process while the exact prompt
        // still awaits its completion projection. Fence retries against that owned
        // run rather than treating process retirement as a new cancellation target.
        let cancelled_run_matches = provider_run_id.is_none()
            && self
                .cancelled_leased_prompt_provider_run_id(&leased_agent, &active_prompt)
                .is_some_and(|run| {
                    self.successor_provider_run_id(&leased_agent, &run) == stopped_run
                });
        if provider_run_id.as_deref() != Some(stopped_run.as_str()) && !cancelled_run_matches {
            return Err(DaemonError::LocalTransport {
                operation: "cancel leased prompt",
                message: "active worker provider run did not match the cancellation identity"
                    .to_string(),
            });
        }
        if active_prompt.status() == crate::session::PromptStatus::Cancelling {
            return Ok(crate::session::PromptCancellation {
                prompt: active_prompt,
                started_next: None,
            });
        }
        // A turn held for worker capacity never reached its provider, so it is
        // settled here instead of interrupting the provider.
        let cancellation = match self.cancel_leased_turn_waiting_for_capacity(leased_agent_id)? {
            Some(cancellation) => cancellation,
            None => self.app.cancel_active_prompt_internal(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
                None,
            )?,
        };
        self.app.leased_workflow_turns.retain(|_, binding| {
            binding.leased_agent_id != leased_agent_id
                || binding.home_prompt_id != expected_home_prompt_id
                || binding.provider_run_id != stopped_run
        });
        Ok(cancellation)
    }

    pub fn complete_leased_workflow_prompt_for_provider_run(
        &mut self,
        provider_run_id: &str,
    ) -> Result<Option<crate::session::PromptCompletion>, DaemonError> {
        let Some((binding_key, binding)) = self
            .app
            .leased_workflow_turns
            .iter()
            .find(|(_, binding)| {
                binding.provider_run_id == provider_run_id
                    && self
                        .app
                        .leased_agents
                        .get(&binding.leased_agent_id)
                        .and_then(|agent| agent.active_home_prompt_id.as_deref())
                        == Some(binding.home_prompt_id.as_str())
            })
            .map(|(key, binding)| (key.clone(), binding.clone()))
        else {
            return Ok(None);
        };
        let leased_agent = self
            .app
            .leased_agents
            .get(&binding.leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: binding.leased_agent_id.clone(),
            })?;
        if self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .is_none()
        {
            self.app.leased_workflow_turns.remove(&binding_key);
            return Ok(None);
        }
        let completion = self.app.complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(provider_run_id),
        )?;
        self.app.leased_workflow_turns.remove(&binding_key);
        Ok(Some(completion))
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;

    fn submit_cancellable_prompt(
        app: &mut crate::app::DaemonApp,
        suffix: &str,
    ) -> (String, String, String, String, String) {
        let lease = RemoteLeaseRuntime::new(app)
            .create_execution_lease(
                "home-kernel-cancel-test",
                &format!("home-session-{suffix}"),
                &format!("home-agent-{suffix}"),
                false,
                &format!("user-{suffix}"),
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (home_prompt_id, provider_run_id) =
            submit_home_prompt(app, &lease, &leased_agent, suffix);
        (
            leased_agent.id,
            leased_agent.backing_session_id,
            leased_agent.backing_agent_id,
            home_prompt_id,
            provider_run_id,
        )
    }

    /// One more home prompt on a leased agent: returns its id and the worker run it started on.
    fn submit_home_prompt(
        app: &mut crate::app::DaemonApp,
        lease: &crate::execution_lease::ExecutionLease,
        leased_agent: &LeasedAgent,
        suffix: &str,
    ) -> (String, String) {
        let (home_prompt_id, provider_run_id, outcome) =
            offer_home_prompt(app, lease, leased_agent, suffix);
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        (home_prompt_id, provider_run_id)
    }

    fn offer_home_prompt(
        app: &mut crate::app::DaemonApp,
        lease: &crate::execution_lease::ExecutionLease,
        leased_agent: &LeasedAgent,
        suffix: &str,
    ) -> (String, String, PromptSubmissionOutcome) {
        let home_prompt_id = format!("home-prompt-{suffix}");
        let context = RemoteGitTurnContext {
            home_session_id: lease.home_session_id.clone(),
            home_agent_id: lease.home_agent_id.clone(),
            home_prompt_id: home_prompt_id.clone(),
            home_turn_id: format!("home-turn-{suffix}"),
            source_attachment_id: None,
            workspace_live_sync_mode: None,
            prompt_origin: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            prompt_summary: "run-scoped cancellation test".to_string(),
        };
        RemoteLeaseRuntime::new(app)
            .begin_leased_prompt_receipt(&leased_agent.id, &home_prompt_id)
            .unwrap();
        let (provider_run_id, outcome) = RemoteLeaseRuntime::new(app)
            .submit_leased_prompt_with_workflow_context(
                &leased_agent.id,
                "run-scoped cancellation prompt\n",
                Vec::new(),
                None,
                Some(context),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .expect("worker should accept the prompt");
        (home_prompt_id, provider_run_id, outcome)
    }

    fn reconciled_phase(
        app: &mut crate::app::DaemonApp,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> LeasedPromptReceiptPhase {
        let lease_id = app
            .leased_agents
            .get(leased_agent_id)
            .unwrap()
            .lease_id
            .clone();
        RemoteLeaseRuntime::new(app)
            .reconcile_leased_prompt_receipt(leased_agent_id, home_prompt_id, &lease_id)
            .expect("the worker should settle its receipt")
            .phase
    }

    // A hot reload can take the worker's program between the turn's start and the answer to the
    // home. The home then asks for the receipt, and must learn that the turn runs or has finished.
    #[test]
    fn a_turn_the_worker_started_is_accepted_without_its_answer_to_the_home() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, _, _, home_prompt, run) = submit_cancellable_prompt(&mut app, "answer-lost");
        assert_eq!(
            reconciled_phase(&mut app, &leased, &home_prompt),
            LeasedPromptReceiptPhase::Active
        );
        RemoteLeaseRuntime::new(&mut app)
            .settle_leased_prompt(&leased)
            .expect("worker prompt should complete");
        RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased, &run, false)
            .unwrap()
            .expect("the finished turn should project");
        assert_eq!(
            reconciled_phase(&mut app, &leased, &home_prompt),
            LeasedPromptReceiptPhase::Completed
        );
    }

    // A hot reload keeps the lease, but not an admission that was still running: no worker
    // prompt exists for it, so the home must not wait for its outcome for ever.
    #[test]
    fn an_admission_interrupted_under_a_held_lease_is_settled() {
        use crate::transport::relay_peer::LeasedPromptRejection;
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, _, _, running, run) = submit_cancellable_prompt(&mut app, "interrupted");
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        for home_prompt in ["before-the-run", "after-the-run"] {
            runtime
                .begin_leased_prompt_receipt(&leased, home_prompt)
                .unwrap();
        }
        runtime
            .update_leased_prompt_receipt(
                &leased,
                "after-the-run",
                WorkerPromptReceiptPhase::Dispatching,
                Some(&run),
            )
            .unwrap();
        for (home_prompt, phase) in [
            ("before-the-run", LeasedPromptReceiptPhase::WaitingForMemory),
            (
                "after-the-run",
                LeasedPromptReceiptPhase::AdmissionRejected(LeasedPromptRejection::Interrupted),
            ),
            (running.as_str(), LeasedPromptReceiptPhase::Active),
        ] {
            assert_eq!(reconciled_phase(&mut app, &leased, home_prompt), phase);
        }
    }

    // A program replaced while the provider started leaves the accepted message in the queue and no
    // turn running. A stop that finds no turn must not leave it there: it would start later.
    #[test]
    fn a_stop_ends_a_leased_prompt_that_waits_in_the_queue() {
        use crate::transport::relay_peer::LeasedPromptRejection;
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, running, run) = submit_cancellable_prompt(&mut app, "runs");
        let leased_agent = app.leased_agents.get(&leased).cloned().unwrap();
        let lease = app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .unwrap();
        let stop_waiting = |app: &mut crate::app::DaemonApp, waiting: &str| {
            assert_eq!(
                app.prompt_owner_queued_prompt_count_for_agent(&session, &agent)
                    .unwrap(),
                1
            );
            let stopped = RemoteLeaseRuntime::new(app)
                .cancel_leased_prompt(&leased, waiting, &run)
                .expect("the worker stops the message that waits");
            assert_eq!(
                stopped.prompt.status(),
                crate::session::PromptStatus::Cancelled
            );
            assert_eq!(
                app.prompt_owner_queued_prompt_count_for_agent(&session, &agent)
                    .unwrap(),
                0,
                "nothing is left that could start later"
            );
            assert_eq!(
                reconciled_phase(app, &leased, waiting),
                LeasedPromptReceiptPhase::AdmissionRejected(LeasedPromptRejection::NotReceived),
                "the home learns that it is over"
            );
        };

        let (behind, _, outcome) = offer_home_prompt(&mut app, &lease, &leased_agent, "behind");
        assert!(matches!(outcome, PromptSubmissionOutcome::Queued { .. }));
        stop_waiting(&mut app, &behind);
        assert_eq!(
            reconciled_phase(&mut app, &leased, &running),
            LeasedPromptReceiptPhase::Active,
            "the running turn goes on"
        );

        let (alone, _, _) = offer_home_prompt(&mut app, &lease, &leased_agent, "alone");
        app.prompt_owner_complete_active_prompt_only(&session, &agent)
            .unwrap();
        app.leased_agents
            .get_mut(&leased)
            .unwrap()
            .active_home_prompt_id = Some(alone.clone());
        stop_waiting(&mut app, &alone);
        assert!(app
            .leased_agents
            .get(&leased)
            .unwrap()
            .active_home_prompt_id
            .is_none());
    }

    /// A stop for a prompt that is over here must say so, or the home takes the worker for silent.
    fn assert_stop_learns_that_it_is_over(
        app: &mut crate::app::DaemonApp,
        leased: &str,
        home_prompt: &str,
        run: &str,
    ) {
        use crate::transport::relay_peer::LeasedPromptRejection;
        for named_run in [run, "no-run"] {
            let stopped =
                RemoteLeaseRuntime::new(app).cancel_leased_prompt(leased, home_prompt, named_run);
            assert!(
                matches!(stopped, Err(DaemonError::NoActivePrompt { .. })),
                "{named_run}: {stopped:?}"
            );
        }
        let late = RemoteLeaseRuntime::new(app)
            .begin_leased_prompt_receipt(leased, home_prompt)
            .unwrap()
            .expect("the receipt stands");
        assert_eq!(
            late.receipt.phase,
            WorkerPromptReceiptPhase::Rejected(LeasedPromptRejection::NotReceived),
            "a copy that arrives late is not admitted"
        );
    }

    // The home asks once more before it sends the next message: its first stop may have been
    // answered while it ended the turn by itself.
    #[test]
    fn a_repeated_stop_of_a_message_taken_out_of_the_queue_learns_that_it_is_over() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, running, run) = submit_cancellable_prompt(&mut app, "runs");
        let leased_agent = app.leased_agents.get(&leased).cloned().unwrap();
        let lease = app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .unwrap();
        let (waiting, _, outcome) = offer_home_prompt(&mut app, &lease, &leased_agent, "waits");
        assert!(matches!(outcome, PromptSubmissionOutcome::Queued { .. }));
        RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &waiting, &run)
            .expect("the worker stops the message that waits");

        assert_stop_learns_that_it_is_over(&mut app, &leased, &waiting, &run);
        assert_eq!(
            app.prompt_owner_queued_prompt_count_for_agent(&session, &agent)
                .unwrap(),
            0
        );
        assert_eq!(
            reconciled_phase(&mut app, &leased, &running),
            LeasedPromptReceiptPhase::Active,
            "the running turn goes on"
        );
    }

    // The worker's program is replaced while the provider starts: the next program finds the
    // message in the queue and no turn. The stop is repeated there, and by the program after it.
    #[test]
    fn a_repeated_stop_learns_from_a_restarted_worker_that_the_message_is_over() {
        crate::test_support::isolated_env_test!();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let (leased, session, agent, _, run) = submit_cancellable_prompt(&mut app, "runs");
        struct ReleaseLeasedRunOnDrop(String, String);
        impl Drop for ReleaseLeasedRunOnDrop {
            fn drop(&mut self) {
                let _ = crate::hot_reload::release_leased_run(&self.0, &self.1);
            }
        }
        let _release_leased = ReleaseLeasedRunOnDrop(session.clone(), agent.clone());
        let leased_agent = app.leased_agents.get(&leased).cloned().unwrap();
        let lease = app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .unwrap();
        let (waiting, _, _) = offer_home_prompt(&mut app, &lease, &leased_agent, "waits");
        app.prompt_owner_complete_active_prompt_only(&session, &agent)
            .unwrap();
        app.leased_agents
            .get_mut(&leased)
            .unwrap()
            .active_home_prompt_id = Some(waiting.clone());
        let restart = |mut app: crate::app::DaemonApp| {
            let prepared = crate::hot_reload::PreparedForTests::new();
            app.shutdown_cleanup()
                .expect("the worker stops for its next program");
            drop(app);
            crate::hot_reload::pass_prepared_to_next_program_for_tests(prepared);
            crate::app::DaemonApp::bootstrap(config.clone()).expect("the next program starts")
        };

        let mut app = restart(app);
        assert_eq!(
            app.prompt_owner_queued_prompt_count_for_agent(&session, &agent)
                .unwrap(),
            1,
            "the next program finds the message in the queue"
        );
        RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &waiting, &run)
            .expect("the restarted worker stops the message that waits");
        assert_stop_learns_that_it_is_over(&mut app, &leased, &waiting, &run);

        let mut app = restart(app);
        assert_stop_learns_that_it_is_over(&mut app, &leased, &waiting, &run);
        assert_eq!(
            app.prompt_owner_queued_prompt_count_for_agent(&session, &agent)
                .unwrap(),
            0,
            "nothing is left that could start later"
        );
    }

    // Only the rejection of this very prompt under this very lease says that nothing can start.
    #[test]
    fn a_message_that_may_still_arrive_is_never_called_over() {
        use crate::transport::relay_peer::LeasedPromptRejection;
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, _, _, _, run) = submit_cancellable_prompt(&mut app, "runs");
        let (other, ..) = submit_cancellable_prompt(&mut app, "other-agent");
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        for (home_prompt, phase, bound) in [
            ("on-its-way-in", None, false),
            ("on-its-way-in-with-a-run", None, true),
            (
                "interrupted",
                Some(LeasedPromptRejection::Interrupted),
                true,
            ),
            ("refused", Some(LeasedPromptRejection::NotReceived), false),
        ] {
            runtime
                .begin_leased_prompt_receipt(&leased, home_prompt)
                .unwrap();
            runtime
                .update_leased_prompt_receipt(
                    &leased,
                    home_prompt,
                    phase.map_or(
                        WorkerPromptReceiptPhase::Dispatching,
                        WorkerPromptReceiptPhase::Rejected,
                    ),
                    bound.then_some(run.as_str()),
                )
                .unwrap();
        }
        runtime
            .wait_for_leased_prompt_memory(&leased, "waits-for-memory")
            .unwrap();
        let this = app.leased_agents.get(&leased).cloned().unwrap();
        let other = app.leased_agents.get(&other).cloned().unwrap();
        let mut renewed = this.clone();
        renewed.lease_id = "another-lease".into();
        let mut over = |leased_agent: &LeasedAgent, home_prompt: &str| {
            RemoteLeaseRuntime::new(&mut app)
                .leased_turn_is_certainly_over(leased_agent, home_prompt)
                .unwrap()
        };
        assert!(over(&this, "refused"));
        assert!(!over(&renewed, "refused"), "refused under another lease");
        assert!(!over(&other, "refused"), "refused for another agent");
        for home_prompt in [
            "on-its-way-in",
            "on-its-way-in-with-a-run",
            "interrupted",
            "waits-for-memory",
            "never-received",
        ] {
            assert!(!over(&this, home_prompt), "{home_prompt}");
        }
    }

    // A worker short of memory answers the home, which keeps the message and sends it again. That
    // is over only when the lease is.
    #[test]
    fn a_prompt_that_waits_for_memory_is_settled_only_without_its_lease() {
        use crate::transport::relay_peer::LeasedPromptRejection;
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, ..) = submit_cancellable_prompt(&mut app, "before-the-wait");
        RemoteLeaseRuntime::new(&mut app)
            .wait_for_leased_prompt_memory(&leased, "waits")
            .unwrap();
        assert_eq!(
            reconciled_phase(&mut app, &leased, "waits"),
            LeasedPromptReceiptPhase::WaitingForMemory
        );
        let lease_id = app.leased_agents.remove(&leased).unwrap().lease_id;
        assert_eq!(
            RemoteLeaseRuntime::new(&mut app)
                .reconcile_leased_prompt_receipt(&leased, "waits", &lease_id)
                .unwrap()
                .phase,
            LeasedPromptReceiptPhase::AdmissionRejected(LeasedPromptRejection::NotReceived)
        );
    }

    // MP-08 / MP-10 / MP-11: queue admission journals the native invocation,
    // including its catalog binding, before it can ever reach dispatch.
    #[test]
    fn queued_leased_native_selection_survives_private_prompt_restart() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased_id, _, _, _, run_id) = submit_cancellable_prompt(&mut app, "native-recovery");
        let selections = crate::transport::relay_peer::LeasedNativeSkills {
            catalog_revision: 19,
            selections: vec![crate::skill::v2::SkillSelection::Native {
                entry_id: "entry".into(),
                name: "review".into(),
                provider: "codex".into(),
                account_profile: "profile".into(),
                execution_id: "execution".into(),
                inventory_revision: "inventory".into(),
            }],
        };
        let prepared = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_submission(
                &leased_id,
                "native queued",
                "",
                vec![],
                None,
                None,
                vec![],
                Default::default(),
                selections.clone(),
            )
            .unwrap();
        let (_, outcome) = RemoteLeaseRuntime::new(&mut app)
            .finish_prepared_leased_prompt_submission(prepared, run_id)
            .unwrap();
        let PromptSubmissionOutcome::Queued { prompt } = outcome else {
            panic!("must queue behind active prompt")
        };
        let private =
            crate::session::DurablePromptPrivateState::from_prompt("session", &prompt).unwrap();
        let persisted = serde_json::to_value(&private).unwrap();
        assert_eq!(
            persisted["leased_native_skills"],
            serde_json::to_value(&selections).unwrap()
        );
        let public = serde_json::to_value(&prompt).unwrap();
        assert!(public.get("leased_native_skills").is_none());
        let mut restored: crate::session::PromptQueueItem = serde_json::from_value(public).unwrap();
        restored.restore_durable_private_state(&serde_json::from_value(persisted).unwrap());
        let restored = restored.into_pending_queue_item("promoted");
        let private =
            crate::session::DurablePromptPrivateState::from_prompt("session", &restored).unwrap();
        assert_eq!(
            serde_json::to_value(private).unwrap()["leased_native_skills"],
            serde_json::to_value(selections).unwrap()
        );
    }

    #[test]
    fn prepared_leased_prompt_attachment_rolls_back_when_submission_is_aborted() {
        use base64::Engine as _;

        let _env = crate::env_lock::lock();
        let dir = crate::test_support::TestTempDir::new("row2475-leased-prepare-rollback");
        let chariox_home = dir.path().join("worker-home");
        std::fs::create_dir_all(&chariox_home).expect("create worker home");
        let prev_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &chariox_home);
        struct RestoreHome(Option<std::ffi::OsString>);
        impl Drop for RestoreHome {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("CHARIOX_HOME", value),
                    None => std::env::remove_var("CHARIOX_HOME"),
                }
            }
        }
        let _restore = RestoreHome(prev_home);

        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased_id, _, _, _, _) = submit_cancellable_prompt(&mut app, "rollback-check");
        let attachment = RelayPromptAttachment {
            url: "chariox-cloud://artifact/leased-rollback".to_string(),
            mime: "text/plain".to_string(),
            filename: Some("leased-rollback.txt".to_string()),
            contents_base64: Some(
                base64::engine::general_purpose::STANDARD.encode("worker rollback body"),
            ),
        };
        let prepared = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_submission(
                &leased_id,
                "leased prompt with attachment",
                "",
                vec![attachment],
                None,
                None,
                vec![],
                Default::default(),
                Default::default(),
            )
            .expect("prepare leased prompt submission");
        let staged_path = crate::provider::prompt_attachments::resolve_local_attachment_path(
            prepared.materialized_attachments[0].url(),
        )
        .expect("materialized local path");
        let staged_path = std::path::PathBuf::from(staged_path);
        assert!(
            staged_path.exists(),
            "prepared leased attachment must exist before commit or abort"
        );
        // Dropping `prepared` before `finish_prepared_leased_prompt_submission` simulates a
        // post-prepare account/launch failure and must remove the worker file immediately.
        drop(prepared);
        assert!(
            !staged_path.exists(),
            "aborted prepared leased prompt must remove its materialized attachment file"
        );
    }

    #[test]
    fn leased_prompt_cancellation_rejects_mismatched_identity_without_touching_active_prompt() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).expect("worker should boot");
        let (leased_agent_id, session_id, agent_id, home_prompt_id, provider_run_id) =
            submit_cancellable_prompt(&mut app, "cancel-identity-test");
        let active_before = app
            .prompt_owner_active_prompt_for_agent(&session_id, &agent_id)
            .expect("active prompt lookup should succeed")
            .expect("leased prompt should be active");

        for (requested_home_prompt_id, requested_run_id) in [
            ("successor-home-prompt", provider_run_id.as_str()),
            (home_prompt_id.as_str(), "successor-provider-run"),
        ] {
            assert!(
                RemoteLeaseRuntime::new(&mut app)
                    .cancel_leased_prompt(
                        &leased_agent_id,
                        requested_home_prompt_id,
                        requested_run_id,
                    )
                    .is_err(),
                "cancellation must reject a different home prompt or provider run"
            );
            let active_after = app
                .prompt_owner_active_prompt_for_agent(&session_id, &agent_id)
                .expect("active prompt lookup should succeed")
                .expect("mismatched cancellation must leave the active prompt in place");
            assert_eq!(active_after.id(), active_before.id());
            assert_eq!(active_after.status(), active_before.status());
            assert_eq!(
                app.leased_agents
                    .get(&leased_agent_id)
                    .and_then(|leased_agent| leased_agent.active_home_prompt_id.as_deref()),
                Some(home_prompt_id.as_str()),
                "mismatched cancellation must retain the actual home-prompt binding"
            );
            let active_run_id = app
                .providers
                .get_run_for_agent(&session_id, &agent_id)
                .map(|run| run.id().to_string());
            assert_eq!(
                active_run_id.as_deref(),
                Some(provider_run_id.as_str()),
                "mismatched cancellation must not change the active provider run"
            );
        }
    }

    /// The provider signs in again: its run ends and the turn goes on on a new one.
    fn relaunch(app: &mut crate::app::DaemonApp, session: &str, agent: &str, run: &str) -> String {
        app.providers
            .terminate_run_provider_only(session, run)
            .unwrap();
        let request = RemoteLeaseRuntime::new(app)
            .prepare_leased_turn_relaunch(session, agent)
            .unwrap()
            .expect("a leased turn is relaunched");
        let successor = app.launch_leased_provider(request).unwrap();
        assert_eq!(
            successor.state(),
            crate::provider::ProviderRunState::Running
        );
        assert_ne!(run, successor.id());
        successor.id().to_string()
    }

    // A relaunch after a provider sign-in keeps the turn on a new run. The home can end the turn
    // before it hears of that: its stop still names the ended run and must reach the turn.
    #[test]
    fn a_stop_that_names_the_run_before_a_relaunch_stops_the_turn_on_its_successor() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, home_prompt, first_run) =
            submit_cancellable_prompt(&mut app, "relaunched");
        let successor = relaunch(&mut app, &session, &agent, &first_run);

        for process_is_gone in [false, false, true] {
            if process_is_gone {
                app.providers
                    .terminate_run_provider_only(&session, &successor)
                    .unwrap();
            }
            let stopped = RemoteLeaseRuntime::new(&mut app)
                .cancel_leased_prompt(&leased, &home_prompt, &first_run)
                .expect("the stop follows the turn to its new run, and may be repeated");
            assert_eq!(
                stopped.prompt.status(),
                crate::session::PromptStatus::Cancelling
            );
        }
        assert!(RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, "another-home-prompt", &first_run)
            .is_err());
    }

    // The turn has ended on its new run and the home never got that answer: its stop must learn
    // that the turn is over, or every next message to the agent waits for it in vain.
    #[test]
    fn a_stop_that_names_the_run_before_a_relaunch_learns_that_the_turn_is_over() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, home_prompt, first_run) =
            submit_cancellable_prompt(&mut app, "relaunched-and-over");
        let successor = relaunch(&mut app, &session, &agent, &first_run);
        RemoteLeaseRuntime::new(&mut app)
            .complete_leased_prompt(&leased, &home_prompt, &successor)
            .unwrap();
        let ending = |app: &mut crate::app::DaemonApp| {
            let (
                _,
                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    completions,
                    ..
                },
            ) = RemoteLeaseRuntime::new(app)
                .drain_leased_runtime_projection_with_recovery(&leased, &first_run, false, true)
                .unwrap()
                .expect("the worker answers for the run that carried the turn");
            completions
        };
        let lost = ending(&mut app);
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert_eq!(
            lost[0].home_prompt_id.as_deref(),
            Some(home_prompt.as_str())
        );

        let stopped = RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(
            &leased,
            &home_prompt,
            &first_run,
        );
        assert!(
            matches!(stopped, Err(DaemonError::NoActivePrompt { .. })),
            "{stopped:?}"
        );
        assert_eq!(
            ending(&mut app),
            lost,
            "the home can still fetch the ending"
        );

        // What the turn left running on the new run is stopped by the same stop.
        start_background_command(&mut app, &session, &agent, &successor);
        RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &home_prompt, &first_run)
            .expect("the background command of the turn is stopped");
        assert!(app.providers.get_run_for_agent(&session, &agent).is_none());
    }

    // The provider signed in twice during one turn, and the home names the run in between: neither
    // the receipt nor the ending knows that one.
    #[test]
    fn a_stop_that_names_the_run_between_two_relaunches_reaches_the_ended_turn() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, home_prompt, first_run) =
            submit_cancellable_prompt(&mut app, "relaunched-twice");
        let middle_run = relaunch(&mut app, &session, &agent, &first_run);
        let last_run = relaunch(&mut app, &session, &agent, &middle_run);
        RemoteLeaseRuntime::new(&mut app)
            .complete_leased_prompt(&leased, &home_prompt, &last_run)
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased, &first_run, false, true)
            .unwrap()
            .expect("the ended turn should project");

        let stopped = RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(
            &leased,
            &home_prompt,
            &middle_run,
        );
        assert!(
            matches!(stopped, Err(DaemonError::NoActivePrompt { .. })),
            "{stopped:?}"
        );
        start_background_command(&mut app, &session, &agent, &last_run);
        RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &home_prompt, &middle_run)
            .expect("the background command of the turn is stopped");
        assert!(app.providers.get_run_for_agent(&session, &agent).is_none());
    }

    // The person stopped the message before the home knew its run, the run was replaced, and the
    // turn ended there. That stop names no run, and must still learn that the turn is over.
    #[test]
    fn a_stop_without_a_run_learns_that_the_relaunched_turn_is_over() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, home_prompt, first_run) =
            submit_cancellable_prompt(&mut app, "stopped-without-a-run");
        let successor = relaunch(&mut app, &session, &agent, &first_run);
        let stop = |app: &mut crate::app::DaemonApp| {
            RemoteLeaseRuntime::new(app).cancel_leased_prompt(&leased, &home_prompt, "no-run")
        };
        assert!(
            matches!(stop(&mut app), Err(DaemonError::LocalTransport { .. })),
            "the turn still runs"
        );
        RemoteLeaseRuntime::new(&mut app)
            .complete_leased_prompt(&leased, &home_prompt, &successor)
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased, &first_run, false, true)
            .unwrap()
            .expect("the ended turn should project");

        let lease_id = app.leased_agents.get(&leased).unwrap().lease_id.clone();
        let receipt = RemoteLeaseRuntime::new(&mut app)
            .reconcile_leased_prompt_receipt(&leased, &home_prompt, &lease_id)
            .expect("the receipt says that the turn is over");
        assert_eq!(receipt.phase, LeasedPromptReceiptPhase::Completed);
        assert_eq!(
            receipt.worker_provider_run_id, first_run,
            "a drain for the admitted run is answered for its successor"
        );
        let stopped = stop(&mut app);
        assert!(
            matches!(stopped, Err(DaemonError::NoActivePrompt { .. })),
            "{stopped:?}"
        );

        // What the turn left running still writes: the home may not go on as if it were over.
        start_background_command(&mut app, &session, &agent, &successor);
        let stopped = stop(&mut app);
        assert!(
            matches!(stopped, Err(DaemonError::LocalTransport { .. })),
            "{stopped:?}"
        );
        assert!(app.providers.get_run_for_agent(&session, &agent).is_some());
    }

    // The agent works on a later message and has dropped the ending of the one before it. A stop
    // for that one must learn that it is over, and may not touch the later one.
    #[test]
    fn a_stop_for_an_earlier_turn_learns_that_it_is_over_while_a_later_one_runs() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, earlier, run) = submit_cancellable_prompt(&mut app, "earlier");
        complete_and_project(&mut app, &leased, &earlier, &run);
        let leased_agent = app.leased_agents.get(&leased).cloned().unwrap();
        let lease = app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .unwrap();
        let (later, _) = submit_home_prompt(&mut app, &lease, &leased_agent, "later");
        let running = app
            .prompt_owner_active_prompt_for_agent(&session, &agent)
            .unwrap()
            .unwrap();
        assert!(app
            .leased_agents
            .get(&leased)
            .unwrap()
            .replayable_completion
            .is_none());

        for named_run in [run.as_str(), "no-run"] {
            let stopped = RemoteLeaseRuntime::new(&mut app)
                .cancel_leased_prompt(&leased, &earlier, named_run);
            assert!(
                matches!(stopped, Err(DaemonError::NoActivePrompt { .. })),
                "{named_run}: {stopped:?}"
            );
        }
        let stopped =
            RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(&leased, "never-received", &run);
        assert!(
            matches!(stopped, Err(DaemonError::LocalTransport { .. })),
            "a prompt this worker does not know is not over for certain: {stopped:?}"
        );
        assert_eq!(
            app.prompt_owner_active_prompt_for_agent(&session, &agent)
                .unwrap()
                .unwrap(),
            running
        );
        assert_eq!(
            app.leased_agents
                .get(&leased)
                .unwrap()
                .active_home_prompt_id
                .as_deref(),
            Some(later.as_str())
        );
    }

    // Only a turn that can no longer start, run or write is over for certain.
    #[test]
    fn a_turn_that_may_still_run_is_never_called_over() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, running, _) =
            submit_cancellable_prompt(&mut app, "still-running");
        let leased_agent = app.leased_agents.get(&leased).cloned().unwrap();
        let lease = app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .unwrap();
        let (queued, _, outcome) =
            offer_home_prompt(&mut app, &lease, &leased_agent, "still-queued");
        assert!(matches!(outcome, PromptSubmissionOutcome::Queued { .. }));
        let over = |app: &mut crate::app::DaemonApp, home_prompt: &str| {
            let leased_agent = app.leased_agents.get(&leased).cloned().unwrap();
            RemoteLeaseRuntime::new(app)
                .leased_turn_is_certainly_over(&leased_agent, home_prompt)
                .unwrap()
        };
        assert!(!over(&mut app, &running), "it is the agent's turn");
        assert!(!over(&mut app, &queued), "it waits in the queue");
        // The worker names another home prompt, but its own turn is still the first one.
        app.leased_agents
            .get_mut(&leased)
            .unwrap()
            .active_home_prompt_id = Some("another-home-prompt".into());
        assert!(!over(&mut app, &running), "its own prompt is active");
        app.leased_agents
            .get_mut(&leased)
            .unwrap()
            .active_home_prompt_id = None;

        // The turn is taken out while its end is written, and its end is not published at once.
        let runtime_session = app.sessions.get_session(&session).unwrap();
        let owner = app.prompt_state_owner.clone();
        let removal = owner
            .begin_turn_removal(
                &runtime_session,
                &agent,
                None,
                crate::runtime::prompt_state::TurnTake::Any,
                |taken| crate::durable_prompt_state::EndedTurnSettlement {
                    prompt: taken.clone(),
                    provider_run_id: None,
                    workflow_step: None,
                    failure: None,
                    failed_thread: None,
                    provider_termination: None,
                },
            )
            .unwrap();
        let ended = removal.commit();
        assert!(!over(&mut app, &running), "its end is not published yet");
        owner.release_ended_turn(&session, &agent, ended.prompt.id());
        assert!(over(&mut app, &running));
        assert!(!over(&mut app, &queued), "it still waits in the queue");
    }

    #[test]
    fn repeated_leased_cancellation_retains_exact_prompt_until_worker_completion() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, home_prompt, run) =
            submit_cancellable_prompt(&mut app, "cancel-retry");
        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased, &home_prompt)
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .update_leased_prompt_receipt(
                &leased,
                &home_prompt,
                WorkerPromptReceiptPhase::Accepted,
                Some(&run),
            )
            .unwrap();
        let first = RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &home_prompt, &run)
            .unwrap();
        assert_eq!(
            first.prompt.status(),
            crate::session::PromptStatus::Cancelling
        );
        assert!(RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &home_prompt, "other-run")
            .is_err());
        app.providers
            .terminate_run_provider_only(&session, &run)
            .unwrap();
        assert!(app.providers.get_run_for_agent(&session, &agent).is_none());
        let repeated = RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &home_prompt, &run)
            .unwrap();
        assert_eq!(repeated, first);
        assert_eq!(
            app.prompt_owner_active_prompt_for_agent(&session, &agent)
                .unwrap()
                .unwrap(),
            first.prompt
        );
        RemoteLeaseRuntime::new(&mut app)
            .settle_leased_prompt(&leased)
            .unwrap();
        let records = app.terminal.drain_completion_records(
            &session,
            &app.leased_agents
                .get(&leased)
                .unwrap()
                .backing_attachment_id,
        );
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].provider_run_id, run,
            "MP-08/MP-10 retired execution must retain the exact run on its completion record"
        );
    }

    #[test]
    fn cancellation_after_deferred_message_still_cancels_active_prompt() {
        let provider = "codex";
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, home_prompt, run) =
            submit_cancellable_prompt(&mut app, provider);
        let leased_agent = app.leased_agents.get_mut(&leased).unwrap();
        leased_agent.provider = provider.to_string();
        let attachment = leased_agent.backing_attachment_id.clone();
        let completed_at_ms = leased_agent.active_home_prompt_started_at_ms.unwrap() + 1;
        app.terminal_mut().fan_out_output(
            &session,
            &run,
            Some(&agent),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some("commentary-output".to_string()),
            vec![attachment.clone()],
            b"Running the requested command.",
        );
        RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased, &run, false)
            .unwrap();
        app.terminal_mut().record_assistant_message_completion(
            &session,
            &run,
            Some(&agent),
            vec![attachment],
            "intermediate-message",
            completed_at_ms,
        );
        assert!(RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased, &run, false)
            .unwrap()
            .is_none());
        let cached = app.leased_agents.get(&leased).unwrap();
        let completion = cached.replayable_completion.as_ref().unwrap();
        assert_eq!(
            completion.home_prompt_id.as_deref(),
            Some(home_prompt.as_str())
        );
        assert_eq!(completion.provider_run_id, run);
        assert!(cached.projected_completion_keys.is_empty());
        assert_eq!(
            cached.active_home_prompt_id.as_deref(),
            Some(home_prompt.as_str())
        );
        assert!(app
            .prompt_owner_active_prompt_for_agent(&session, &agent)
            .unwrap()
            .is_some());
        assert!(app.providers.get_run_for_agent(&session, &agent).is_some());

        let cancellation = RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &home_prompt, &run)
            .expect("a deferred message must not acknowledge a running turn as settled");
        assert_eq!(
            cancellation.prompt.status(),
            crate::session::PromptStatus::Cancelling
        );
        app.providers
            .terminate_run_provider_only(&session, &run)
            .unwrap();
        assert!(app.providers.get_run_for_agent(&session, &agent).is_none());
        assert_eq!(
            app.providers.get_run(&run).unwrap().state(),
            crate::provider::ProviderRunState::Ended
        );
    }

    #[test]
    fn cancellation_after_completion_projection_reports_exact_prompt_settled() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, home_prompt, run) =
            submit_cancellable_prompt(&mut app, "cancel-after-projection");
        RemoteLeaseRuntime::new(&mut app)
            .complete_leased_prompt(&leased, &home_prompt, &run)
            .unwrap();
        let projection = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased, &run, false, true)
            .unwrap()
            .expect("completed prompt should project");
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            completions,
            ..
        } = projection.1;
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some(home_prompt.as_str())
        );
        assert!(app
            .leased_agents
            .get(&leased)
            .unwrap()
            .active_home_prompt_id
            .is_none());
        assert!(
            matches!(
                RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(&leased, &home_prompt, &run),
                Err(DaemonError::NoActivePrompt { .. })
            ),
            "MP-08/MP-09/MP-10/MP-11: exact completed cancellation must report settlement"
        );
        assert!(matches!(
            RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(&leased, "other-prompt", &run),
            Err(DaemonError::LocalTransport { .. })
        ));
        assert!(
            matches!(
                RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(
                    &leased,
                    &home_prompt,
                    "other-run"
                ),
                Err(DaemonError::NoActivePrompt { .. })
            ),
            "the turn is over whatever run the stop names"
        );
        assert!(app
            .prompt_owner_active_prompt_for_agent(&session, &agent)
            .unwrap()
            .is_none());
        RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased, "successor prompt\n", Vec::new())
            .unwrap();
        let successor = app
            .prompt_owner_active_prompt_for_agent(&session, &agent)
            .unwrap()
            .unwrap();
        app.leased_agents
            .get_mut(&leased)
            .unwrap()
            .active_home_prompt_id = Some("successor-home".into());
        assert!(matches!(
            RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(&leased, &home_prompt, &run),
            Err(DaemonError::NoActivePrompt { .. })
        ));
        assert_eq!(
            app.prompt_owner_active_prompt_for_agent(&session, &agent)
                .unwrap()
                .unwrap(),
            successor
        );
        assert_eq!(
            app.leased_agents
                .get(&leased)
                .unwrap()
                .active_home_prompt_id
                .as_deref(),
            Some("successor-home")
        );
    }

    fn start_background_command(
        app: &mut crate::app::DaemonApp,
        session: &str,
        agent: &str,
        run: &str,
    ) {
        let recipients = app.attachments.list_session_attachment_ids(session);
        app.fan_out_output_for_agent(
            session,
            run,
            Some(agent),
            crate::terminal::TerminalOutputKind::ProviderTool,
            Some("bg".into()),
            recipients,
            br#"{"id":"bg","tool":"Bash","status":"running","started_at_ms":1,"background":true,"finished_at_ms":null}"#,
        );
    }

    fn complete_and_project(
        app: &mut crate::app::DaemonApp,
        leased: &str,
        prompt: &str,
        run: &str,
    ) {
        RemoteLeaseRuntime::new(app)
            .complete_leased_prompt(leased, prompt, run)
            .unwrap();
        RemoteLeaseRuntime::new(app)
            .drain_leased_runtime_projection_with_recovery(leased, run, false, true)
            .unwrap()
            .expect("completed prompt should project");
    }

    #[test]
    fn a_late_stop_for_a_finished_prompt_leaves_the_run_its_successor_works_on() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, prompt_a, run) =
            submit_cancellable_prompt(&mut app, "stop-fence-a");
        complete_and_project(&mut app, &leased, &prompt_a, &run);
        let leased_agent = app.leased_agents.get(&leased).cloned().unwrap();
        let lease = app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .unwrap();
        // The provider run is reused: prompt B ends its turn with background work still running.
        let (prompt_b, run_b) = submit_home_prompt(&mut app, &lease, &leased_agent, "stop-fence-b");
        assert_eq!(run_b, run, "the next prompt works on the same provider run");
        complete_and_project(&mut app, &leased, &prompt_b, &run);
        start_background_command(&mut app, &session, &agent, &run);
        let live = |app: &crate::app::DaemonApp| {
            app.providers
                .get_run_for_agent(&session, &agent)
                .is_some_and(|run| run.state() != crate::provider::ProviderRunState::Ended)
        };

        // A's stop arrives late: A is finished, and B's work is not A's.
        assert!(matches!(
            RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(&leased, &prompt_a, &run),
            Err(DaemonError::NoActivePrompt { .. })
        ));
        assert!(live(&app), "a stop for A leaves B's run and work alone");

        RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &prompt_b, &run)
            .expect("B's own stop ends B's work");
        assert!(!live(&app));
    }

    #[test]
    fn a_stop_for_a_run_working_after_its_turn_ended_stops_that_run() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (leased, session, agent, home_prompt, run) =
            submit_cancellable_prompt(&mut app, "stop-held-run");
        RemoteLeaseRuntime::new(&mut app)
            .complete_leased_prompt(&leased, &home_prompt, &run)
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection_with_recovery(&leased, &run, false, true)
            .unwrap()
            .expect("completed prompt should project");
        let live = |app: &crate::app::DaemonApp| {
            app.providers
                .get_run_for_agent(&session, &agent)
                .is_some_and(|run| run.state() != crate::provider::ProviderRunState::Ended)
        };
        // An idle run is not working: the stop only learns its turn settled.
        assert!(matches!(
            RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(&leased, &home_prompt, &run),
            Err(DaemonError::NoActivePrompt { .. })
        ));
        assert!(live(&app));

        // The provider's background command is still running.
        start_background_command(&mut app, &session, &agent, &run);
        assert!(matches!(
            RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(
                &leased,
                &home_prompt,
                "other-run"
            ),
            Err(DaemonError::LocalTransport { .. })
        ));
        assert!(live(&app), "another run's stop leaves the run alone");
        let cancellation = RemoteLeaseRuntime::new(&mut app)
            .cancel_leased_prompt(&leased, &home_prompt, &run)
            .expect("the run working with no prompt is stopped");
        assert_eq!(cancellation.prompt.id(), home_prompt);
        assert!(
            !live(&app),
            "the provider run no longer works in the workspace"
        );
        // A repeated stop finds the run gone and reports the turn settled.
        assert!(matches!(
            RemoteLeaseRuntime::new(&mut app).cancel_leased_prompt(&leased, &home_prompt, &run),
            Err(DaemonError::NoActivePrompt { .. })
        ));
    }

    #[test]
    fn leased_prompt_receipt_requires_exact_active_or_completed_worker_evidence() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).expect("worker should boot");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel-receipt-test",
                "home-session-receipt-test",
                "home-agent-receipt-test",
                false,
                "user-receipt-test",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let home_prompt_id = "home-prompt-receipt-test";
        let context = RemoteGitTurnContext {
            home_session_id: lease.home_session_id.clone(),
            home_agent_id: lease.home_agent_id.clone(),
            home_prompt_id: home_prompt_id.to_string(),
            home_turn_id: "home-turn-receipt-test".to_string(),
            source_attachment_id: None,
            workspace_live_sync_mode: None,
            prompt_origin: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            prompt_summary: "receipt query test".to_string(),
        };
        let (provider_run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt_with_workflow_context(
                &leased_agent.id,
                "receipt query prompt\n",
                Vec::new(),
                None,
                Some(context),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .expect("worker should accept the prompt");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));

        let active = RemoteLeaseRuntime::new(&mut app)
            .leased_prompt_receipt(&leased_agent.id, home_prompt_id)
            .expect("active receipt query should succeed")
            .expect("exact active prompt should have a receipt");
        assert_eq!(active.home_prompt_id, home_prompt_id);
        assert_eq!(active.worker_provider_run_id, provider_run_id);
        assert_eq!(active.phase, LeasedPromptReceiptPhase::Active);
        assert!(RemoteLeaseRuntime::new(&mut app)
            .leased_prompt_receipt(&leased_agent.id, "different-home-prompt")
            .expect("unmatched receipt query should succeed")
            .is_none());

        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased_agent.id, home_prompt_id)
            .unwrap();
        // The relay admission path records this pair before accepting the receipt.
        let backing = app
            .prompt_owner_active_prompt_for_agent_snapshot(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .unwrap()
            .unwrap();
        let mut receipt = app
            .worker_prompt_receipts
            .get(&leased_agent.id, home_prompt_id)
            .unwrap()
            .clone();
        receipt.backing_prompt_id = Some(backing.id().into());
        app.worker_prompt_receipts.persist(receipt).unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .update_leased_prompt_receipt(
                &leased_agent.id,
                home_prompt_id,
                WorkerPromptReceiptPhase::Accepted,
                Some(&provider_run_id),
            )
            .unwrap();
        assert_eq!(
            RemoteLeaseRuntime::new(&mut app)
                .leased_prompt_receipt(&leased_agent.id, home_prompt_id)
                .unwrap()
                .unwrap()
                .phase,
            LeasedPromptReceiptPhase::Active
        );

        RemoteLeaseRuntime::new(&mut app)
            .settle_leased_prompt(&leased_agent.id)
            .expect("worker prompt should complete");
        let Some((
            _,
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                completions,
                ..
            },
        )) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .unwrap()
        else {
            panic!("MP-08/MP-10 exact worker completion must project");
        };
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some(home_prompt_id)
        );
        let original_message_id = completions[0].message_id.clone();
        app.providers
            .terminate_run_provider_only(&leased_agent.backing_session_id, &provider_run_id)
            .unwrap();
        if let Some((
            _,
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                completions,
                ..
            },
        )) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased_agent.id, &provider_run_id, false)
            .unwrap()
        {
            assert!(completions.is_empty(),
                "MP-08/MP-10 an ended run must not emit an unscoped duplicate after its settled turn");
        }
        assert_eq!(
            app.leased_agents
                .get(&leased_agent.id)
                .unwrap()
                .replayable_completion
                .as_ref()
                .unwrap()
                .message_id,
            original_message_id
        );

        let completed = RemoteLeaseRuntime::new(&mut app)
            .leased_prompt_receipt(&leased_agent.id, home_prompt_id)
            .expect("completed receipt query should succeed")
            .expect("exact completed prompt should have a receipt");
        assert_eq!(completed.home_prompt_id, home_prompt_id);
        assert_eq!(completed.worker_provider_run_id, provider_run_id);
        assert_eq!(completed.phase, LeasedPromptReceiptPhase::Completed);

        app.leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent should remain registered")
            .replayable_completion
            .as_mut()
            .expect("completion receipt should exist")
            .provider_run_id = "unrelated-worker-run".to_string();
        assert!(RemoteLeaseRuntime::new(&mut app)
            .leased_prompt_receipt(&leased_agent.id, home_prompt_id)
            .expect("invalid completion receipt query should succeed")
            .is_none());
    }

    #[test]
    fn queued_steer_receipt_is_exact_durable_and_rejected_only_after_proven_non_admission() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).expect("worker should boot");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel-steer-receipt-test",
                "home-session-steer-receipt-test",
                "home-agent-steer-receipt-test",
                false,
                "user-steer-receipt-test",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let target_home_prompt_id = "home-prompt-steer-receipt-test";
        let (worker_provider_run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "active receipt target\n", Vec::new())
            .expect("worker should accept the active prompt");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
        app.leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent should remain registered")
            .active_home_prompt_id = Some(target_home_prompt_id.to_string());

        let steer_id = "home-queued-steer-receipt-test";
        let (_, dispatch) = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                steer_id,
                target_home_prompt_id,
                "queued steer payload\n",
                "",
                Vec::new(),
            )
            .expect("worker should prepare exact steer");
        assert!(
            dispatch.is_some(),
            "first delivery must prepare one dispatch"
        );
        assert!(RemoteLeaseRuntime::new(&mut app)
            .reserve_leased_prompt_steer(
                &leased_agent.id,
                steer_id,
                target_home_prompt_id,
                &worker_provider_run_id,
            )
            .expect("worker should durably reserve exact steer"));
        RemoteLeaseRuntime::new(&mut app)
            .mark_leased_prompt_steer_accepted(
                &leased_agent.id,
                steer_id,
                target_home_prompt_id,
                &worker_provider_run_id,
            )
            .expect("worker should settle accepted delivery");

        let (_, duplicate_dispatch) = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                steer_id,
                target_home_prompt_id,
                "queued steer payload\n",
                "",
                Vec::new(),
            )
            .expect("exact retry should read the prior receipt");
        assert!(
            duplicate_dispatch.is_none(),
            "accepted steer must never dispatch twice"
        );
        assert!(
            RemoteLeaseRuntime::new(&mut app)
                .reserve_leased_prompt_steer(
                    &leased_agent.id,
                    steer_id,
                    target_home_prompt_id,
                    "different-worker-run",
                )
                .is_err(),
            "a receipt cannot be reused for a different worker run"
        );

        let rejected_steer_id = "home-rejected-steer-receipt-test";
        let (_, rejected_dispatch) = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                rejected_steer_id,
                target_home_prompt_id,
                "rejected steer payload\n",
                "",
                Vec::new(),
            )
            .expect("second exact steer should prepare");
        assert!(rejected_dispatch.is_some());
        assert!(RemoteLeaseRuntime::new(&mut app)
            .reserve_leased_prompt_steer(
                &leased_agent.id,
                rejected_steer_id,
                target_home_prompt_id,
                &worker_provider_run_id,
            )
            .expect("second steer should reserve"));
        assert!(!RemoteLeaseRuntime::new(&mut app)
            .mark_leased_prompt_steer_rejected(
                &leased_agent.id,
                rejected_steer_id,
                target_home_prompt_id,
                &worker_provider_run_id,
            )
            .expect("an ambiguous Dispatching receipt must remain held"));
        let dispatching = RemoteLeaseRuntime::new(&mut app)
            .leased_prompt_receipt(&leased_agent.id, rejected_steer_id)
            .expect("dispatching receipt query should succeed")
            .expect("reservation should leave an exact dispatching receipt");
        assert_eq!(
            dispatching.phase,
            LeasedPromptReceiptPhase::SteerDispatching
        );
        assert!(RemoteLeaseRuntime::new(&mut app)
            .mark_leased_prompt_steer_definitely_not_accepted(
                &leased_agent.id,
                rejected_steer_id,
                target_home_prompt_id,
                &worker_provider_run_id,
            )
            .expect("known non-admission should settle rejection"));
        assert!(
            RemoteLeaseRuntime::new(&mut app)
                .mark_leased_prompt_steer_accepted(
                    &leased_agent.id,
                    rejected_steer_id,
                    target_home_prompt_id,
                    &worker_provider_run_id,
                )
                .is_err(),
            "a rejected receipt cannot be upgraded to acceptance"
        );

        let tombstone_steer_id = "home-tombstone-steer-receipt-test";
        let tombstone = RemoteLeaseRuntime::new(&mut app)
            .reconcile_leased_prompt_steer_receipt(
                &leased_agent.id,
                tombstone_steer_id,
                target_home_prompt_id,
                &worker_provider_run_id,
                &lease.id,
            )
            .expect("exact reconciliation should create a non-acceptance tombstone");
        assert_eq!(tombstone.phase, LeasedPromptReceiptPhase::SteerRejected);
        assert!(
            RemoteLeaseRuntime::new(&mut app)
                .prepare_leased_prompt_steer(
                    &leased_agent.id,
                    tombstone_steer_id,
                    target_home_prompt_id,
                    "late original relay request\n",
                    "",
                    Vec::new(),
                )
                .is_err(),
            "a delayed original request must not dispatch after a rejection tombstone"
        );
        assert!(
            RemoteLeaseRuntime::new(&mut app)
                .reconcile_leased_prompt_steer_receipt(
                    &leased_agent.id,
                    tombstone_steer_id,
                    target_home_prompt_id,
                    "different-worker-run",
                    &lease.id,
                )
                .is_err(),
            "a tombstone cannot be queried under a different worker run"
        );

        RemoteLeaseRuntime::new(&mut app)
            .settle_leased_prompt(&leased_agent.id)
            .expect("target provider prompt should complete");
        let agent = app
            .leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent should remain registered");
        agent.active_home_prompt_id = None;
        agent.active_home_prompt_started_at_ms = None;

        for (queried_steer_id, expected_phase) in [
            (steer_id, LeasedPromptReceiptPhase::SteerAccepted),
            (rejected_steer_id, LeasedPromptReceiptPhase::SteerRejected),
            (tombstone_steer_id, LeasedPromptReceiptPhase::SteerRejected),
        ] {
            let receipt = RemoteLeaseRuntime::new(&mut app)
                .leased_prompt_receipt(&leased_agent.id, queried_steer_id)
                .expect("exact queued-steer query should succeed")
                .expect("worker should retain the durable steer receipt after completion");
            assert_eq!(receipt.home_prompt_id, queried_steer_id);
            assert_eq!(receipt.worker_provider_run_id, worker_provider_run_id);
            assert_eq!(receipt.phase, expected_phase);
            assert_eq!(
                receipt.target_home_prompt_id.as_deref(),
                Some(target_home_prompt_id)
            );
            assert_eq!(
                receipt.execution_lease_id.as_deref(),
                Some(lease.id.as_str())
            );
        }
    }

    #[test]
    fn row2597_steer_while_leased_run_stays_starting_rides_queued_turn_until_run_ready() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).expect("worker should boot");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel-starting-steer",
                "home-session-starting-steer",
                "home-agent-starting-steer",
                false,
                "user-starting-steer",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let outcome = app
            .providers
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    &leased_agent.backing_session_id,
                    "dev-stub",
                    "managed-dev-stub",
                    "default",
                    "sonnet",
                )
                .with_agent_id(&leased_agent.backing_agent_id),
            )
            .expect("starting provider run");
        let run = outcome.run();
        assert_eq!(run.state(), crate::provider::ProviderRunState::Starting);
        let worker_provider_run_id = run.id().to_string();
        let target_home_prompt_id = "home-prompt-starting-steer";
        let queued_backing = crate::session::PromptQueueItem::new(
            "worker-backing-queued-1",
            &leased_agent.backing_attachment_id,
            &leased_agent.backing_agent_id,
            "initial leased turn",
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context("initial-ctx");
        let session = app
            .sessions
            .get_session(&leased_agent.backing_session_id)
            .expect("backing session");
        let PromptSubmissionOutcome::Queued {
            prompt: queued_prompt,
        } = app
            .prompt_state_owner
            .submit_prepared_prompt(&session, queued_backing, true)
            .expect("queue backing prompt while provider run stays Starting")
        else {
            panic!("expected backing prompt to queue while Starting");
        };
        let queued_backing_id = queued_prompt.id().to_string();
        // Match production `submit_leased_prompt`, which records `accepted_prompt.created_at_ms()`
        // after `submit_prepared_prompt` re-stamps the queued item's timestamp.
        let started_at_ms = queued_prompt.created_at_ms();
        app.mirror_prompt_owner_agent_state(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )
        .expect("mirror queued state");
        let agent = app
            .leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent");
        agent.active_home_prompt_id = Some(target_home_prompt_id.to_string());
        agent.active_home_prompt_started_at_ms = Some(started_at_ms);

        // Steer arrives while the provider run is STILL `Starting`: persisted as `Dispatching`
        // (never premature `Accepted`), attached to the queued turn, and returns a non-pre-admission
        // transport error so the home reconciles until dispatch actually settles it.
        let err_1 = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                "steer-while-starting-1",
                target_home_prompt_id,
                "first urgent note",
                "steer-ctx-1",
                Vec::new(),
            )
            .expect_err("queued steer while Starting must stay uncertain until dispatched");
        assert!(
            matches!(
                err_1,
                DaemonError::LocalTransport {
                    operation: "steer leased prompt",
                    ..
                }
            ),
            "expected uncertain steer transport error while Starting, got {err_1:?}"
        );

        // Exact retry while still Starting stays `Dispatching` and does not duplicate text.
        let duplicate_err = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                "steer-while-starting-1",
                target_home_prompt_id,
                "first urgent note",
                "steer-ctx-1",
                Vec::new(),
            )
            .expect_err("duplicate steer id while Dispatching must not replay");
        assert!(
            matches!(
                duplicate_err,
                DaemonError::LocalTransport {
                    operation: "steer leased prompt",
                    ..
                }
            ),
            "expected unresolved Dispatching error on retry, got {duplicate_err:?}"
        );

        // A second distinct steer while still Starting appends in FIFO order and stays Dispatching.
        let err_2 = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                "steer-while-starting-2",
                target_home_prompt_id,
                "second urgent note",
                "steer-ctx-2",
                Vec::new(),
            )
            .expect_err("second queued steer while Starting must also wait for dispatch");
        assert!(
            matches!(
                err_2,
                DaemonError::LocalTransport {
                    operation: "steer leased prompt",
                    ..
                }
            ),
            "expected uncertain steer error for second steer, got {err_2:?}"
        );

        // Reconciling before promotion sees `SteerDispatching` (NOT premature `SteerAccepted`).
        for steer_id in ["steer-while-starting-1", "steer-while-starting-2"] {
            let reconciled = RemoteLeaseRuntime::new(&mut app)
                .reconcile_leased_prompt_steer_receipt(
                    &leased_agent.id,
                    steer_id,
                    target_home_prompt_id,
                    &worker_provider_run_id,
                    &lease.id,
                )
                .expect("reconcile while Starting should succeed");
            assert_eq!(reconciled.phase, LeasedPromptReceiptPhase::SteerDispatching);
        }

        // When the run finally transitions Starting -> Running, promotes the queued prompt, and
        // dispatches it to the provider, both receipts transition `Dispatching -> SteerAccepted`
        // and the promoted turn carries the original prompt plus both steers in exact order.
        app.providers
            .mark_run_running(&worker_provider_run_id)
            .expect("run becomes Ready/Running");
        let promoted = app
            .prompt_owner_activate_next_queued_prompt_for_dispatch(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
                Some(&queued_backing_id),
            )
            .expect("activate queued turn when run is ready")
            .expect("queued turn present");
        RemoteLeaseRuntime::new(&mut app)
            .settle_queued_leased_prompt_steers_for_backing_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
                promoted.id(),
                Some(promoted.created_at_ms()),
                true,
            )
            .expect("settling queued steers after dispatch should succeed");
        assert_eq!(
            promoted.prompt(),
            "initial leased turn\n\nfirst urgent note\n\nsecond urgent note"
        );
        assert!(promoted.hidden_system_context().contains("initial-ctx"));
        assert!(promoted.hidden_system_context().contains("steer-ctx-1"));
        assert!(promoted.hidden_system_context().contains("steer-ctx-2"));

        for steer_id in ["steer-while-starting-1", "steer-while-starting-2"] {
            let reconciled = RemoteLeaseRuntime::new(&mut app)
                .reconcile_leased_prompt_steer_receipt(
                    &leased_agent.id,
                    steer_id,
                    target_home_prompt_id,
                    &worker_provider_run_id,
                    &lease.id,
                )
                .expect("reconcile after dispatch should succeed");
            assert_eq!(reconciled.phase, LeasedPromptReceiptPhase::SteerAccepted);
        }

        // A third steer after the promoted turn is active and Running dispatches directly.
        let (run_id_3, dispatch_3) = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                "steer-after-running-3",
                target_home_prompt_id,
                "third live steer",
                "steer-ctx-3",
                Vec::new(),
            )
            .expect("steer after promotion and Running should dispatch directly");
        assert_eq!(run_id_3, worker_provider_run_id);
        assert!(
            dispatch_3.is_some(),
            "active Running turn must return a live steer dispatch"
        );

        // Negative control: once the run has Ended, steering is still rejected.
        app.providers
            .terminate_run_provider_only(&leased_agent.backing_session_id, &worker_provider_run_id)
            .expect("end run");
        let ended_err = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                "steer-after-ended",
                target_home_prompt_id,
                "too late",
                "",
                Vec::new(),
            )
            .expect_err("ended provider run must still reject steers");
        assert!(
            matches!(
                ended_err,
                DaemonError::NoActiveProviderRun { .. }
                    | DaemonError::InvalidProviderRunState {
                        state: crate::provider::ProviderRunState::Ended,
                        ..
                    }
            ),
            "expected ended-run rejection, got {ended_err:?}"
        );
    }

    #[test]
    fn row2597_steer_while_leased_run_stays_starting_without_matching_queued_turn_refuses_cleanly()
    {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).expect("worker should boot");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel-starting-refuse",
                "home-session-starting-refuse",
                "home-agent-starting-refuse",
                false,
                "user-starting-refuse",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let run = app
            .providers
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    &leased_agent.backing_session_id,
                    "dev-stub",
                    "managed-dev-stub",
                    "default",
                    "sonnet",
                )
                .with_agent_id(&leased_agent.backing_agent_id),
            )
            .expect("starting provider run")
            .into_run();
        assert_eq!(run.state(), crate::provider::ProviderRunState::Starting);
        let worker_provider_run_id = run.id().to_string();
        let target_home_prompt_id = "home-prompt-starting-refuse";
        let agent = app
            .leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent");
        agent.active_home_prompt_id = Some(target_home_prompt_id.to_string());
        agent.active_home_prompt_started_at_ms = Some(1);

        // Order 2a: run is `Starting` with no backing prompt queued at all -> deterministic
        // pre-send refusal (`InvalidProviderRunState { state: Starting }`) and no steer receipt.
        let empty_err = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                "steer-refused-empty",
                target_home_prompt_id,
                "must stay retryable",
                "ctx-empty",
                Vec::new(),
            )
            .expect_err("steer without a matching queued turn while Starting must refuse");
        assert!(
            matches!(
                empty_err,
                DaemonError::InvalidProviderRunState {
                    ref provider_run_id,
                    state: crate::provider::ProviderRunState::Starting,
                    operation: "steer leased prompt",
                } if provider_run_id == &worker_provider_run_id
            ),
            "expected Starting InvalidProviderRunState refusal, got {empty_err:?}"
        );
        assert!(
            RemoteLeaseRuntime::new(&mut app)
                .worker_steer_receipt(&leased_agent.id, "steer-refused-empty")
                .is_none(),
            "refused steer must not persist a Dispatching receipt"
        );

        // Order 2b: run is `Starting` with a queued prompt belonging to a different turn
        // (mismatched `created_at_ms`, no matching `worker_prompt_receipts` row) -> refuses cleanly
        // without mutating the unrelated queued prompt or persisting a steer receipt.
        let unrelated = crate::session::PromptQueueItem::new(
            "worker-backing-unrelated",
            &leased_agent.backing_attachment_id,
            &leased_agent.backing_agent_id,
            "unrelated queued turn",
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context("unrelated-ctx");
        let session = app
            .sessions
            .get_session(&leased_agent.backing_session_id)
            .expect("backing session");
        let PromptSubmissionOutcome::Queued {
            prompt: queued_unrelated,
        } = app
            .prompt_state_owner
            .submit_prepared_prompt(&session, unrelated, true)
            .expect("queue unrelated prompt")
        else {
            panic!("expected unrelated prompt to queue");
        };
        let agent = app
            .leased_agents
            .get_mut(&leased_agent.id)
            .expect("leased agent");
        agent.active_home_prompt_started_at_ms =
            Some(queued_unrelated.created_at_ms().saturating_sub(1));

        let mismatch_err = RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased_agent.id,
                "steer-refused-mismatch",
                target_home_prompt_id,
                "must not attach to wrong turn",
                "ctx-mismatch",
                Vec::new(),
            )
            .expect_err("steer with mismatched queued turn while Starting must refuse");
        assert!(
            matches!(
                mismatch_err,
                DaemonError::InvalidProviderRunState {
                    ref provider_run_id,
                    state: crate::provider::ProviderRunState::Starting,
                    operation: "steer leased prompt",
                } if provider_run_id == &worker_provider_run_id
            ),
            "expected Starting InvalidProviderRunState refusal on mismatch, got {mismatch_err:?}"
        );
        assert!(
            RemoteLeaseRuntime::new(&mut app)
                .worker_steer_receipt(&leased_agent.id, "steer-refused-mismatch")
                .is_none(),
            "mismatched refusal must not persist a steer receipt"
        );
        let untouched = app
            .prompt_owner_peek_next_queued_prompt(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("peek unrelated queued prompt")
            .expect("unrelated queued prompt still present");
        assert_eq!(untouched.prompt(), "unrelated queued turn");
        assert_eq!(untouched.hidden_system_context(), "unrelated-ctx");
    }

    #[test]
    fn row2597_starting_queued_steer_survives_hot_reload_and_settles_on_dispatch() {
        struct ReleaseLeasedRunOnDrop {
            session_id: String,
            agent_id: String,
        }
        impl Drop for ReleaseLeasedRunOnDrop {
            fn drop(&mut self) {
                let _ = crate::hot_reload::release_leased_run(&self.session_id, &self.agent_id);
            }
        }

        let mut config1 = crate::config::DaemonConfig::for_tests();
        config1.accept_remote_leases = true;
        let config2 = config1.clone();

        let mut worker1 = crate::app::DaemonApp::bootstrap(config1).expect("worker1 boot");
        let lease = RemoteLeaseRuntime::new(&mut worker1)
            .create_execution_lease(
                "home-kernel-hr",
                "home-session-hr",
                "home-agent-hr",
                false,
                "user-hr",
            )
            .expect("lease");
        let leased = RemoteLeaseRuntime::new(&mut worker1)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent");
        let run = worker1
            .providers
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    &leased.backing_session_id,
                    "dev-stub",
                    "managed-dev-stub",
                    "default",
                    "sonnet",
                )
                .with_agent_id(&leased.backing_agent_id),
            )
            .expect("starting run")
            .into_run();
        assert_eq!(run.state(), crate::provider::ProviderRunState::Starting);
        let worker_run_id = run.id().to_string();
        let target_home_prompt_id = "home-prompt-hr";
        let queued_backing = crate::session::PromptQueueItem::new(
            "worker-backing-hr-1",
            &leased.backing_attachment_id,
            &leased.backing_agent_id,
            "initial turn before reload",
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context("initial-hr-ctx");
        let session = worker1
            .sessions
            .get_session(&leased.backing_session_id)
            .expect("backing session");
        let PromptSubmissionOutcome::Queued { prompt: queued } = worker1
            .prompt_state_owner
            .submit_prepared_prompt(&session, queued_backing, true)
            .expect("queue prompt")
        else {
            panic!("expected queued prompt");
        };
        let queued_id = queued.id().to_string();
        let started_at_ms = queued.created_at_ms();
        worker1
            .mirror_prompt_owner_agent_state(&leased.backing_session_id, &leased.backing_agent_id)
            .expect("mirror");
        worker1
            .worker_prompt_receipts
            .persist(
                crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptRecord {
                    leased_agent_id: leased.id.clone(),
                    backing_prompt_id: Some(queued_id.clone()),
                    receipt: crate::durable_state::worker_prompt_receipts::WorkerPromptReceipt {
                        home_prompt_id: target_home_prompt_id.to_string(),
                        worker_provider_run_id: Some(worker_run_id.clone()),
                        execution_lease_id: lease.id.clone(),
                        phase: WorkerPromptReceiptPhase::Accepted,
                    },
                    caller: None,
                },
            )
            .expect("persist prompt receipt");
        let agent = worker1.leased_agents.get_mut(&leased.id).expect("leased");
        agent.active_home_prompt_id = Some(target_home_prompt_id.to_string());
        agent.active_home_prompt_started_at_ms = Some(started_at_ms);

        let err = RemoteLeaseRuntime::new(&mut worker1)
            .prepare_leased_prompt_steer(
                &leased.id,
                "steer-hr-1",
                target_home_prompt_id,
                "urgent steer across hot reload",
                "steer-hr-ctx",
                Vec::new(),
            )
            .expect_err("queued steer stays Dispatching before reload");
        assert!(matches!(
            err,
            DaemonError::LocalTransport {
                operation: "steer leased prompt",
                ..
            }
        ));

        // Round-trip LeaseHandover through JSON as the hot-reload pipe does.
        let encoded =
            serde_json::to_string(&worker1.lease_handovers()).expect("encode lease handovers");
        drop(worker1);

        let mut worker2 = crate::app::DaemonApp::bootstrap(config2).expect("worker2 boot");
        let _release = ReleaseLeasedRunOnDrop {
            session_id: leased.backing_session_id.clone(),
            agent_id: leased.backing_agent_id.clone(),
        };
        let handovers: Vec<crate::app::lease_handover::LeaseHandover> =
            serde_json::from_str(&encoded).expect("decode lease handovers");
        assert_eq!(handovers.len(), 1);
        worker2
            .restore_handed_over_lease_for_test(handovers.into_iter().next().unwrap())
            .expect("restore handover");

        // The reserved leased run survives hot-reload under the same run id the home holds.
        let reserved = crate::hot_reload::reserved_leased_run_for_agent(
            &leased.backing_session_id,
            &leased.backing_agent_id,
        )
        .expect("reserved leased run must survive hot reload");
        assert_eq!(reserved.id(), worker_run_id);

        // While worker2 still holds the restored lease before dispatch, reconciliation reports
        // `SteerDispatching` (not premature `Accepted` and not false `Interrupted`).
        let during_reload = RemoteLeaseRuntime::new(&mut worker2)
            .reconcile_leased_prompt_steer_receipt(
                &leased.id,
                "steer-hr-1",
                target_home_prompt_id,
                &worker_run_id,
                &lease.id,
            )
            .expect("reconcile on worker2");
        assert_eq!(
            during_reload.phase,
            LeasedPromptReceiptPhase::SteerDispatching
        );

        // Once worker2 promotes and dispatches the restored queued prompt, both the appended steer
        // text and hidden context are intact and the durable receipt transitions to `SteerAccepted`.
        let promoted = worker2
            .prompt_owner_activate_next_queued_prompt_for_dispatch(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                Some(&queued_id),
            )
            .expect("activate restored queued turn")
            .expect("restored queued turn present");
        assert_eq!(
            promoted.prompt(),
            "initial turn before reload\n\nurgent steer across hot reload"
        );
        assert!(promoted.hidden_system_context().contains("initial-hr-ctx"));
        assert!(promoted.hidden_system_context().contains("steer-hr-ctx"));

        RemoteLeaseRuntime::new(&mut worker2)
            .settle_queued_leased_prompt_steers_for_backing_agent(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                promoted.id(),
                Some(promoted.created_at_ms()),
                true,
            )
            .expect("settle queued steer after worker2 dispatch");
        let after_dispatch = RemoteLeaseRuntime::new(&mut worker2)
            .reconcile_leased_prompt_steer_receipt(
                &leased.id,
                "steer-hr-1",
                target_home_prompt_id,
                &worker_run_id,
                &lease.id,
            )
            .expect("reconcile after dispatch");
        assert_eq!(
            after_dispatch.phase,
            LeasedPromptReceiptPhase::SteerAccepted
        );
    }

    #[test]
    fn row2597_starting_queued_steer_is_rejected_on_failed_start_and_stop() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).expect("worker boot");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel-fail",
                "home-session-fail",
                "home-agent-fail",
                false,
                "user-fail",
            )
            .expect("lease");
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent");

        // Part 1: failed Starting launch (`drop_prompt_queued_for_failed_start`) rejects the
        // queued steer (`SteerRejected`, never `SteerAccepted`) so the home never loses it.
        let run1 = app
            .providers
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    &leased.backing_session_id,
                    "dev-stub",
                    "managed-dev-stub",
                    "default",
                    "sonnet",
                )
                .with_agent_id(&leased.backing_agent_id),
            )
            .expect("starting run 1")
            .into_run();
        let run1_id = run1.id().to_string();
        let home_prompt_1 = "home-prompt-fail-start";
        let queued1 = crate::session::PromptQueueItem::new(
            "worker-backing-fail-1",
            &leased.backing_attachment_id,
            &leased.backing_agent_id,
            "turn whose start fails",
            crate::session::PromptStatus::Queued,
        );
        let session = app
            .sessions
            .get_session(&leased.backing_session_id)
            .expect("backing session");
        let PromptSubmissionOutcome::Queued { prompt: queued1 } = app
            .prompt_state_owner
            .submit_prepared_prompt(&session, queued1, true)
            .expect("queue prompt 1")
        else {
            panic!("expected queued prompt 1");
        };
        let started_at_1 = queued1.created_at_ms();
        app.mirror_prompt_owner_agent_state(&leased.backing_session_id, &leased.backing_agent_id)
            .expect("mirror");
        app.worker_prompt_receipts
            .persist(
                crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptRecord {
                    leased_agent_id: leased.id.clone(),
                    backing_prompt_id: Some(queued1.id().to_string()),
                    receipt: crate::durable_state::worker_prompt_receipts::WorkerPromptReceipt {
                        home_prompt_id: home_prompt_1.to_string(),
                        worker_provider_run_id: Some(run1_id.clone()),
                        execution_lease_id: lease.id.clone(),
                        phase: WorkerPromptReceiptPhase::Accepted,
                    },
                    caller: None,
                },
            )
            .expect("persist prompt 1 receipt");
        let agent = app.leased_agents.get_mut(&leased.id).expect("leased");
        agent.active_home_prompt_id = Some(home_prompt_1.to_string());
        agent.active_home_prompt_started_at_ms = Some(started_at_1);

        assert!(RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased.id,
                "steer-failed-start-1",
                home_prompt_1,
                "must not be silently lost on failed start",
                "",
                Vec::new(),
            )
            .is_err());

        let ended_run1 = app
            .providers
            .terminate_run_provider_only(&leased.backing_session_id, &run1_id)
            .expect("terminate run 1");
        RemoteLeaseRuntime::new(&mut app)
            .drop_prompt_queued_for_failed_start(ended_run1.run(), None)
            .expect("drop queued prompt of failed start");
        let session = app
            .sessions
            .get_session(&leased.backing_session_id)
            .expect("session");
        assert!(
            app.prompt_state_owner
                .peek_next_queued_prompt(&session, &leased.backing_agent_id)
                .is_none(),
            "failed start must remove the queued backing prompt"
        );
        let failed_start_receipt = RemoteLeaseRuntime::new(&mut app)
            .reconcile_leased_prompt_steer_receipt(
                &leased.id,
                "steer-failed-start-1",
                home_prompt_1,
                &run1_id,
                &lease.id,
            )
            .expect("reconcile after failed start");
        assert_eq!(
            failed_start_receipt.phase,
            LeasedPromptReceiptPhase::SteerRejected
        );

        // Part 2: cancelling a queued leased prompt (`stop_queued_leased_prompt`) likewise rejects
        // any attached steer (`SteerRejected`, never `SteerAccepted`).
        let run2 = app
            .providers
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    &leased.backing_session_id,
                    "dev-stub",
                    "managed-dev-stub",
                    "default",
                    "sonnet",
                )
                .with_agent_id(&leased.backing_agent_id),
            )
            .expect("starting run 2")
            .into_run();
        let run2_id = run2.id().to_string();
        let home_prompt_2 = "home-prompt-stopped-queued";
        let queued2 = crate::session::PromptQueueItem::new(
            "worker-backing-stop-2",
            &leased.backing_attachment_id,
            &leased.backing_agent_id,
            "turn stopped while queued",
            crate::session::PromptStatus::Queued,
        );
        let PromptSubmissionOutcome::Queued { prompt: queued2 } = app
            .prompt_state_owner
            .submit_prepared_prompt(&session, queued2, true)
            .expect("queue prompt 2")
        else {
            panic!("expected queued prompt 2");
        };
        let started_at_2 = queued2.created_at_ms();
        app.mirror_prompt_owner_agent_state(&leased.backing_session_id, &leased.backing_agent_id)
            .expect("mirror");
        app.worker_prompt_receipts
            .persist(
                crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptRecord {
                    leased_agent_id: leased.id.clone(),
                    backing_prompt_id: Some(queued2.id().to_string()),
                    receipt: crate::durable_state::worker_prompt_receipts::WorkerPromptReceipt {
                        home_prompt_id: home_prompt_2.to_string(),
                        worker_provider_run_id: Some(run2_id.clone()),
                        execution_lease_id: lease.id.clone(),
                        phase: WorkerPromptReceiptPhase::Accepted,
                    },
                    caller: None,
                },
            )
            .expect("persist prompt 2 receipt");
        let agent = app.leased_agents.get_mut(&leased.id).expect("leased");
        agent.active_home_prompt_id = Some(home_prompt_2.to_string());
        agent.active_home_prompt_started_at_ms = Some(started_at_2);

        assert!(RemoteLeaseRuntime::new(&mut app)
            .prepare_leased_prompt_steer(
                &leased.id,
                "steer-stopped-queued-2",
                home_prompt_2,
                "must be rejected when queued turn is stopped",
                "",
                Vec::new(),
            )
            .is_err());

        let leased_snapshot = app.leased_agents.get(&leased.id).cloned().expect("leased");
        let stopped = RemoteLeaseRuntime::new(&mut app)
            .stop_queued_leased_prompt(&leased_snapshot, home_prompt_2)
            .expect("stop queued leased prompt");
        assert!(stopped.is_some(), "queued prompt should be cancelled");
        let stopped_receipt = RemoteLeaseRuntime::new(&mut app)
            .reconcile_leased_prompt_steer_receipt(
                &leased.id,
                "steer-stopped-queued-2",
                home_prompt_2,
                &run2_id,
                &lease.id,
            )
            .expect("reconcile after stop");
        assert_eq!(
            stopped_receipt.phase,
            LeasedPromptReceiptPhase::SteerRejected
        );
    }

    #[test]
    fn row2597_starting_queued_steer_reports_interrupted_after_cold_restart() {
        let mut config1 = crate::config::DaemonConfig::for_tests();
        config1.accept_remote_leases = true;
        let config2 = config1.clone();

        let mut worker1 = crate::app::DaemonApp::bootstrap(config1).expect("worker1 boot");
        let lease = RemoteLeaseRuntime::new(&mut worker1)
            .create_execution_lease(
                "home-kernel-cold",
                "home-session-cold",
                "home-agent-cold",
                false,
                "user-cold",
            )
            .expect("lease");
        let leased = RemoteLeaseRuntime::new(&mut worker1)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent");
        let run = worker1
            .providers
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    &leased.backing_session_id,
                    "dev-stub",
                    "managed-dev-stub",
                    "default",
                    "sonnet",
                )
                .with_agent_id(&leased.backing_agent_id),
            )
            .expect("starting run")
            .into_run();
        let worker_run_id = run.id().to_string();
        let target_home_prompt_id = "home-prompt-cold";
        let queued = crate::session::PromptQueueItem::new(
            "worker-backing-cold-1",
            &leased.backing_attachment_id,
            &leased.backing_agent_id,
            "initial turn before crash",
            crate::session::PromptStatus::Queued,
        );
        let session = worker1
            .sessions
            .get_session(&leased.backing_session_id)
            .expect("backing session");
        let PromptSubmissionOutcome::Queued { prompt: queued } = worker1
            .prompt_state_owner
            .submit_prepared_prompt(&session, queued, true)
            .expect("queue prompt")
        else {
            panic!("expected queued prompt");
        };
        let started_at_ms = queued.created_at_ms();
        worker1
            .mirror_prompt_owner_agent_state(&leased.backing_session_id, &leased.backing_agent_id)
            .expect("mirror");
        let agent = worker1.leased_agents.get_mut(&leased.id).expect("leased");
        agent.active_home_prompt_id = Some(target_home_prompt_id.to_string());
        agent.active_home_prompt_started_at_ms = Some(started_at_ms);

        assert!(RemoteLeaseRuntime::new(&mut worker1)
            .prepare_leased_prompt_steer(
                &leased.id,
                "steer-cold-1",
                target_home_prompt_id,
                "urgent steer before cold restart",
                "",
                Vec::new(),
            )
            .is_err());

        // Cold restart without handover: worker2 boots from the same durable store with no live
        // leased agents in memory. Reconciliation must report `AdmissionRejected(Interrupted)`,
        // never `SteerAccepted`, so the home never falsely marks the lost steer delivered.
        drop(worker1);

        let mut worker2 = crate::app::DaemonApp::bootstrap(config2).expect("worker2 boot");
        let after_restart = RemoteLeaseRuntime::new(&mut worker2)
            .reconcile_leased_prompt_steer_receipt(
                &leased.id,
                "steer-cold-1",
                target_home_prompt_id,
                &worker_run_id,
                &lease.id,
            )
            .expect("reconcile after cold restart");
        assert_eq!(
            after_restart.phase,
            LeasedPromptReceiptPhase::AdmissionRejected(
                crate::transport::relay_peer::LeasedPromptRejection::Interrupted
            )
        );
    }
}
