//! Job compute uses the connected service and the kernel gateway. No provider policy lives here.
use super::machine_acquisition::{acquisition_error, money};
use super::*;
use crate::local::{
    ControlPlaneRequest, ControlPlaneResponse, JobMachineOffer, JobMachineRate, JobNeeds,
    MachineAllocationCapability,
};
use crate::room_exec::gateway_placement::{GrantedSend, OriginGrant};
use crate::runtime::command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::runtime::kernel_gateway::Origin;

/// How long a job waits for the machine it acquired to become ready. Boat machines took 5 to 7
/// minutes on staging; this leaves room for a slow boot, and a machine that never comes up is
/// given up and paid for at most this long.
pub(super) const JOB_MACHINE_BOOT_LIMIT: Duration = Duration::from_secs(15 * 60);

/// The code of a job machine given up before it was ready; its message says why, and once its
/// deletion is confirmed, for how long it ran and what it cost.
pub(super) const JOB_MACHINE_NOT_READY: &str = "job_machine_not_ready";

pub(super) struct JobMachine {
    pub(super) machine_label: String,
    pub(super) address: Option<String>,
    pub(super) kernel_id: String,
    pub(super) grant: Arc<dyn GrantedSend>,
    /// Present for a worker the job allocated; a machine the agent already holds has none.
    pub(super) class: Option<JobClass>,
}

pub(super) struct JobClass {
    pub(super) allocation_ref: String,
    pub(super) capability_revision: String,
    pub(super) class_id: String,
    pub(super) rate_per_minute: JobMachineRate,
}

#[cfg(test)]
pub(in crate::runtime) fn stand_in_kernel(kernel_id: &str) -> Option<Arc<dyn GrantedSend>> {
    stand_in_kernels()
        .lock()
        .expect("stand-in kernels")
        .get(kernel_id)
        .cloned()
}

/// Tests reach a second kernel in the same process under the kernel id they name; nothing else
/// stands in for the relay gateway.
#[cfg(test)]
pub(super) fn stand_in_kernels() -> &'static std::sync::Mutex<BTreeMap<String, Arc<dyn GrantedSend>>>
{
    static KERNELS: std::sync::OnceLock<std::sync::Mutex<BTreeMap<String, Arc<dyn GrantedSend>>>> =
        std::sync::OnceLock::new();
    KERNELS.get_or_init(Default::default)
}

/// A machine given up before it was ready was paid for while it booted: once its deletion is
/// confirmed, its reason also says for how long and what it cost. Any other error is unchanged.
fn with_boot_cost(error: DaemonError, lifetime: Duration, rate: &JobMachineRate) -> DaemonError {
    match error {
        DaemonError::MachineRequest { code, message } if code == JOB_MACHINE_NOT_READY => {
            let minutes = (lifetime.as_secs().div_ceil(60)).max(1);
            DaemonError::MachineRequest {
                message: format!(
                    "{message}; it was deleted after {minutes} min and cost {} {}.",
                    money(minutes * rate.amount_micros),
                    rate.currency
                ),
                code,
            }
        }
        error => error,
    }
}

pub(super) fn select_job_class<'a>(
    capability: &'a MachineAllocationCapability,
    needs: &JobNeeds,
) -> Result<&'a JobMachineOffer, DaemonError> {
    if needs.memory_gib == Some(0) || needs.cpus == Some(0) {
        return Err(acquisition_error(
            "invalid_request",
            "Job memory and CPU needs must be positive",
        ));
    }
    let memory = u64::from(needs.memory_gib.unwrap_or(0)).saturating_mul(1024);
    capability
        .job_offers
        .iter()
        .filter(|class| class.usable_memory_mib >= memory && class.vcpu >= needs.cpus.unwrap_or(0))
        .filter(|class| {
            needs.memory_gib.is_some()
                || needs.cpus.is_some()
                || capability.job_default_class_id.as_deref() == Some(class.class_id.as_str())
        })
        .min_by_key(|class| (class.usable_memory_mib, class.vcpu))
        .ok_or_else(|| {
            acquisition_error(
                "capacity_unavailable",
                "No remote machine class covers this job; it can wait locally",
            )
        })
}

impl KernelRuntimeState {
    pub(crate) fn kernel_owner_user_id(&self) -> String {
        self.owned.config_projection.local_owner_user_id()
    }
    pub(crate) fn with_job_router(&self, router: crate::runtime::router::CommandRouter) -> Self {
        let mut state = self.clone();
        state.job_router = Some(Arc::new(router));
        state
    }
    pub(super) async fn job_control_plane(
        &self,
        origin: &Origin,
        request: &ControlPlaneRequest,
        command_id: &str,
    ) -> Result<ControlPlaneResponse, DaemonError> {
        let subject = match origin.grant_id.strip_prefix("job:") {
            Some(job) => Some(self.job_acquisition_subject(job)?),
            None => {
                self.authorize_gateway_request(
                    &origin.grant_id,
                    &LocalDaemonRequest::ControlPlane(request.clone()),
                )?;
                None
            }
        };
        let owner = origin
            .grant_id
            .strip_prefix(super::reach::OWNER_GRANT_PREFIX);
        let internal_owner = owner.is_some() || subject.is_some();
        let caller = KernelCaller {
            user_id: subject
                .as_ref()
                .map(|(_, _, owner)| owner.clone())
                .or_else(|| owner.map(str::to_owned)),
            metaagent_id: subject.as_ref().map(|(_, agent, _)| agent.clone()),
            caller_id: origin.grant_id.clone(),
            caller_kind: if internal_owner {
                KernelCallerKind::LocalClient
            } else {
                KernelCallerKind::Metaagent
            },
            connection_class: Some(if internal_owner {
                crate::local::KernelConnectionClass::Terminal
            } else {
                crate::local::KernelConnectionClass::KernelAgent
            }),
            ..KernelCaller::default()
        };
        let mut command = KernelCommand::from_local_request_with_caller(
            command_id,
            KernelCommandSource::LocalIpc,
            caller,
            None,
            None,
            &LocalDaemonRequest::ControlPlane(request.clone()),
        );
        if let Some((room, agent, _)) = subject {
            command.session_id = Some(room);
            command.agent_id = Some(agent);
        }
        let router = self.job_router.as_ref().ok_or_else(|| {
            acquisition_error(
                "job_router_unavailable",
                "The job gateway is unavailable; retry from your Room",
            )
        })?;
        let response = crate::runtime::control_plane::execute(
            &self.owned.config_projection.snapshot(),
            self,
            &command,
            router.kernel_gateway(),
            request,
        )
        .await?;
        match response {
            LocalDaemonResponse::ControlPlane { result } => Ok(result),
            _ => Err(acquisition_error(
                "control_plane_binding_invalid",
                "The connected service returned another result",
            )),
        }
    }
    /// A rate read is optional for local work and never allocates a machine.
    pub(super) async fn job_compute_quote(
        &self,
        needs: &JobNeeds,
        origin: &Origin,
    ) -> Option<JobMachineOffer> {
        let response = self
            .job_control_plane(origin, &ControlPlaneRequest::Capabilities {}, "job:quote")
            .await
            .ok()?;
        let ControlPlaneResponse::Capabilities {
            machine_allocation: Some(capability),
        } = response
        else {
            return None;
        };
        select_job_class(&capability, needs).ok().cloned()
    }
    pub(super) async fn job_compute_release_job_ref(
        &self,
        job_id: &str,
    ) -> Result<(), DaemonError> {
        let fence = self
            .job_compute_cleanup_request(&ControlPlaneRequest::CancelJob {
                job_ref: job_id.into(),
            })
            .await?;
        if !matches!(fence, ControlPlaneResponse::JobCancelled { ref job_ref } if job_ref == job_id)
        {
            return Err(acquisition_error(
                "control_plane_binding_invalid",
                "The service did not confirm job cancellation",
            ));
        }
        let current = self
            .job_compute_cleanup_request(&ControlPlaneRequest::GetJob {
                job_ref: job_id.into(),
            })
            .await;
        let current = match current {
            Err(error)
                if crate::runtime::cloud_api_client::cloud_error_code(&error)
                    == Some("not_found") =>
            {
                // Fenced first, so no machine can appear for this job any more.
                self.settle_job_acquisition(job_id, None);
                return Ok(());
            }
            response => response?,
        };
        let ControlPlaneResponse::Machine {
            allocation_ref,
            state,
            ..
        } = current
        else {
            return Err(acquisition_error(
                "control_plane_binding_invalid",
                "Job cleanup returned another response",
            ));
        };
        self.settle_job_acquisition(job_id, Some((&allocation_ref, &state)));
        let caps = self
            .job_compute_cleanup_request(&ControlPlaneRequest::Capabilities {})
            .await?;
        let ControlPlaneResponse::Capabilities {
            machine_allocation: Some(capability),
        } = caps
        else {
            return Err(acquisition_error(
                "control_plane_unavailable",
                "The connected machine service is unavailable for cleanup",
            ));
        };
        self.job_compute_release_ref(&allocation_ref, &capability.revision)
            .await
    }
    pub(super) async fn job_compute_acquire(
        &self,
        job_id: &str,
        needs: &JobNeeds,
        timeout_s: u64,
        origin: &Origin,
    ) -> Result<JobMachine, DaemonError> {
        let caps = self
            .job_control_plane(
                origin,
                &ControlPlaneRequest::Capabilities {},
                &format!("job:{job_id}:capabilities"),
            )
            .await?;
        let ControlPlaneResponse::Capabilities {
            machine_allocation: Some(capability),
        } = caps
        else {
            return Err(acquisition_error(
                "capacity_unavailable",
                "This kernel has no remote job service; the job can wait locally",
            ));
        };
        let class = select_job_class(&capability, needs)?.clone();
        let rate = class.rate_per_minute.clone();
        let revision = capability.revision.clone();
        let first = match self
            .job_control_plane(
                origin,
                &ControlPlaneRequest::AcquireJob {
                    capability_revision: revision.clone(),
                    request_id: format!("job:{job_id}"),
                    job_ref: job_id.into(),
                    needs: needs.clone(),
                    timeout_s,
                },
                &format!("job:{job_id}:acquire"),
            )
            .await
        {
            Ok(first) => first,
            Err(error) if matches!(&error, DaemonError::MachineRequest { code, .. } if matches!(code.as_str(), "acquisition_denied" | "acquisition_unanswered" | "approval_required" | "control_plane_unavailable")) => {
                return Err(error)
            }
            Err(error) => return Err(self.reconcile_failed_job_acquisition(job_id, error).await),
        };
        let ControlPlaneResponse::Machine { allocation_ref, .. } = &first else {
            let error = acquisition_error(
                "control_plane_binding_invalid",
                "The connected service did not return a job allocation",
            );
            return Err(self.reconcile_failed_job_acquisition(job_id, error).await);
        };
        let allocation_ref = allocation_ref.clone();
        // The machine is paid for from here, once the service has made it.
        let created = tokio::time::Instant::now();
        if let Err(error) = self.job_record_allocation(job_id, &allocation_ref, &revision) {
            return Err(self.reconcile_failed_job_acquisition(job_id, error).await);
        }
        let result = self
            .wait_for_job_machine(job_id, &allocation_ref, &revision, class, origin, first)
            .await;
        match result {
            Ok(machine) => Ok(machine),
            Err(error) => {
                let error = self.reconcile_failed_job_acquisition(job_id, error).await;
                Err(with_boot_cost(error, created.elapsed(), &rate))
            }
        }
    }
    async fn reconcile_failed_job_acquisition(
        &self,
        job_id: &str,
        error: DaemonError,
    ) -> DaemonError {
        // A missing HTTP receipt does not prove the service rejected the request.
        // Fence the job before lookup so even a delayed acceptance cannot leak a worker.
        match self.job_compute_release_job_ref(job_id).await {
            Ok(()) => match self.job_record_deleted(job_id) {
                Ok(()) => error,
                Err(receipt) => acquisition_error("job_receipt_failed", &format!("{error}; remote machine cleanup was confirmed, but its receipt could not be saved: {receipt}")),
            },
            Err(cleanup) => acquisition_error(
                "job_cleanup_pending",
                &format!("{error}; remote machine cleanup could not be confirmed: {cleanup}"),
            ),
        }
    }
    /// The owner's own grant to the worker, kept for the whole job so its files can still be fetched
    /// after the acquiring request has ended.
    pub(super) fn job_machine_grant(
        &self,
        kernel_id: &str,
        harness: &str,
    ) -> Result<Arc<dyn GrantedSend>, DaemonError> {
        #[cfg(test)]
        if let Some(kernel) = stand_in_kernel(kernel_id) {
            return Ok(kernel);
        }
        let owner = self.owned.config_projection.local_owner_user_id();
        let retained = Origin {
            grant_id: format!("{}{}", super::reach::OWNER_GRANT_PREFIX, owner),
            harness: harness.into(),
        };
        let router = self.job_router.as_ref().ok_or_else(|| {
            acquisition_error("job_router_unavailable", "The job gateway is unavailable")
        })?;
        Ok(Arc::new(OriginGrant::new(
            (**router).clone(),
            retained,
            kernel_id,
        )))
    }
    /// After a restart the gateway no longer knows the private worker a job kept for its files.
    /// The service names the saved allocation again, which binds its pinned target exactly as when
    /// it was acquired; only that kernel is then granted.
    pub(super) async fn job_machine_reattach(
        &self,
        job_id: &str,
        allocation_ref: &str,
        kernel_id: &str,
        harness: &str,
    ) -> Result<Arc<dyn GrantedSend>, DaemonError> {
        let origin = Origin {
            grant_id: format!(
                "{}{}",
                super::reach::OWNER_GRANT_PREFIX,
                self.owned.config_projection.local_owner_user_id()
            ),
            harness: harness.into(),
        };
        let response = self
            .job_control_plane(
                &origin,
                &ControlPlaneRequest::Get {
                    allocation_ref: allocation_ref.into(),
                },
                &format!("job:{job_id}:return"),
            )
            .await?;
        match response {
            ControlPlaneResponse::Machine {
                purpose,
                access_state,
                kernel_target: Some(target),
                ..
            } if purpose.as_deref() == Some("offload_job")
                && access_state == "available"
                && target.kernel_id == kernel_id =>
            {
                self.job_machine_grant(kernel_id, harness)
            }
            ControlPlaneResponse::Machine { state, .. } if is_removed_machine_state(&state) => {
                Err(acquisition_error(
                    "machine_released",
                    &format!("The remote job machine {allocation_ref} is {state}."),
                ))
            }
            _ => Err(acquisition_error(
                "job_target_unavailable",
                "The kept remote machine has no reachable worker kernel. Retry later; chariox.jobs.cancel gives its files up",
            )),
        }
    }
    /// Checks whether the machine service already reports a job's rented worker as removed.
    /// Returns `None` while the machine is still active or if the service cannot be reached,
    /// so transient network/service blips keep normal reconnect patience.
    pub(super) async fn job_compute_machine_removed(&self, allocation_ref: &str) -> Option<String> {
        let response = tokio::time::timeout(
            Duration::from_secs(3),
            self.job_compute_cleanup_request(&ControlPlaneRequest::Get {
                allocation_ref: allocation_ref.into(),
            }),
        )
        .await
        .ok()?;
        match response {
            Ok(ControlPlaneResponse::Machine {
                allocation_ref: observed,
                state,
                ..
            }) if observed == allocation_ref && is_removed_machine_state(&state) => Some(state),
            Err(error)
                if crate::runtime::cloud_api_client::cloud_error_code(&error)
                    == Some("not_found") =>
            {
                Some("deleted".into())
            }
            _ => None,
        }
    }
    async fn wait_for_job_machine(
        &self,
        job_id: &str,
        allocation_ref: &str,
        capability_revision: &str,
        class: JobMachineOffer,
        origin: &Origin,
        mut response: ControlPlaneResponse,
    ) -> Result<JobMachine, DaemonError> {
        let deadline = tokio::time::Instant::now() + JOB_MACHINE_BOOT_LIMIT;
        loop {
            let ControlPlaneResponse::Machine {
                state,
                access_state,
                access_reason,
                kernel_target,
                revision,
                machine_label,
                address,
                purpose,
                ..
            } = response
            else {
                return Err(acquisition_error(
                    "control_plane_binding_invalid",
                    "The connected service did not return a job machine",
                ));
            };
            if purpose.as_deref() != Some("offload_job") {
                return Err(acquisition_error(
                    "control_plane_binding_invalid",
                    "The allocation is not a job worker",
                ));
            }
            if state == "ready" && access_state == "available" {
                let target = kernel_target.ok_or_else(|| {
                    acquisition_error(
                        "control_plane_binding_invalid",
                        "The job worker has no verified kernel identity",
                    )
                })?;
                return Ok(JobMachine {
                    machine_label: machine_label.unwrap_or_else(|| "remote job".into()),
                    address,
                    grant: self.job_machine_grant(&target.kernel_id, &origin.harness)?,
                    kernel_id: target.kernel_id,
                    class: Some(JobClass {
                        allocation_ref: allocation_ref.into(),
                        capability_revision: capability_revision.into(),
                        class_id: class.class_id,
                        rate_per_minute: class.rate_per_minute,
                    }),
                });
            }
            let machine = match machine_label.as_deref() {
                Some(label) => format!("{} machine {label}", class.class_id),
                None => format!("{} machine", class.class_id),
            };
            let given_up = match (state.as_str(), access_reason.as_deref()) {
                ("failed", Some(reason)) => Some(format!("failed while starting ({reason})")),
                ("failed", None) => Some("failed while starting".into()),
                ("deleting" | "deleted" | "released", _) => {
                    Some("was deleted before it was ready".into())
                }
                // What still kept it from the job, such as a worker kernel the gateway cannot
                // reach, is the reason a person can act on.
                (_, reason) if tokio::time::Instant::now() >= deadline => {
                    let minutes = JOB_MACHINE_BOOT_LIMIT.as_secs() / 60;
                    Some(match reason {
                        Some(reason) => format!("was not ready after {minutes} min ({reason})"),
                        None => format!("was not ready after {minutes} min"),
                    })
                }
                _ => None,
            };
            if let Some(why) = given_up {
                return Err(acquisition_error(
                    JOB_MACHINE_NOT_READY,
                    &format!("The remote {machine} {why}"),
                ));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            response = loop {
                let read = self
                    .job_control_plane(
                        origin,
                        &ControlPlaneRequest::Get {
                            allocation_ref: allocation_ref.into(),
                        },
                        &format!("job:{job_id}:get:{revision}"),
                    )
                    .await;
                match read {
                    // A service interruption while the machine boots says nothing about the
                    // machine: read it again rather than give it up. If the interruption lasts
                    // through the boot limit, report the machine, its last access reason and the
                    // read failure through the same cleanup and cost notice path.
                    Err(error)
                        if matches!(error, DaemonError::LocalTransport { .. })
                            && crate::runtime::cloud_api_client::cloud_error_is_retryable(
                                &error,
                            ) =>
                    {
                        if tokio::time::Instant::now() < deadline {
                            tracing::warn!(
                                %error,
                                job_id,
                                "job machine read retrying while it boots"
                            );
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        } else {
                            let minutes = JOB_MACHINE_BOOT_LIMIT.as_secs() / 60;
                            let why = match access_reason.as_deref() {
                                Some(reason) => {
                                    format!("was not ready after {minutes} min ({reason}; {error})")
                                }
                                None => format!("was not ready after {minutes} min ({error})"),
                            };
                            return Err(acquisition_error(
                                JOB_MACHINE_NOT_READY,
                                &format!("The remote {machine} {why}"),
                            ));
                        }
                    }
                    read => break read?,
                }
            };
        }
    }
    /// Cleanup keeps only the accepted allocation receipt, so ending a provider run cannot leak its VM.
    pub(super) async fn job_compute_release_ref(
        &self,
        allocation_ref: &str,
        capability_revision: &str,
    ) -> Result<(), DaemonError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        loop {
            let result = tokio::time::timeout_at(
                deadline,
                self.job_compute_release_attempt(allocation_ref, capability_revision),
            )
            .await
            .unwrap_or_else(|_| {
                Err(acquisition_error(
                    "job_cleanup_pending",
                    "The job ended; the machine service has not yet confirmed deletion",
                ))
            });
            match result {
                Err(error)
                    if matches!(error, DaemonError::LocalTransport { .. })
                        && crate::runtime::cloud_api_client::cloud_error_is_retryable(&error)
                        && tokio::time::Instant::now() < deadline =>
                {
                    // An uncertain release may have committed. Re-read its receipt
                    // before deciding whether another release is needed.
                    tracing::warn!(%error, "job machine cleanup retrying after service interruption");
                    tokio::time::sleep_until(
                        (tokio::time::Instant::now() + Duration::from_secs(2)).min(deadline),
                    )
                    .await;
                }
                result => return result,
            }
        }
    }

    async fn job_compute_release_attempt(
        &self,
        allocation_ref: &str,
        capability_revision: &str,
    ) -> Result<(), DaemonError> {
        let current = match self
            .job_compute_cleanup_request(&ControlPlaneRequest::Get {
                allocation_ref: allocation_ref.into(),
            })
            .await
        {
            Err(error)
                if crate::runtime::cloud_api_client::cloud_error_code(&error)
                    == Some("not_found") =>
            {
                return Ok(());
            }
            other => other?,
        };
        let ControlPlaneResponse::Machine {
            revision,
            state,
            allocation_ref: observed,
            kernel_target,
            ..
        } = current
        else {
            return Err(acquisition_error(
                "control_plane_binding_invalid",
                "Cleanup did not return the job allocation",
            ));
        };
        if observed != allocation_ref {
            return Err(acquisition_error(
                "control_plane_binding_invalid",
                "Cleanup returned another allocation",
            ));
        }
        if matches!(state.as_str(), "deleted" | "released") {
            if let (Some(router), Some(target)) = (&self.job_router, &kernel_target) {
                router
                    .kernel_gateway()
                    .forget_job_machine(&target.kernel_id)
                    .await;
            }
            return Ok(());
        }
        if state != "deleting" {
            self.job_compute_cleanup_request(&ControlPlaneRequest::Release {
                allocation_ref: allocation_ref.into(),
                capability_revision: capability_revision.into(),
                request_id: format!("job-release:{allocation_ref}:{revision}"),
                expected_revision: revision,
            })
            .await?;
        }
        loop {
            let result = match self
                .job_compute_cleanup_request(&ControlPlaneRequest::Get {
                    allocation_ref: allocation_ref.into(),
                })
                .await
            {
                Err(error)
                    if crate::runtime::cloud_api_client::cloud_error_code(&error)
                        == Some("not_found") =>
                {
                    if let (Some(router), Some(target)) = (&self.job_router, &kernel_target) {
                        router
                            .kernel_gateway()
                            .forget_job_machine(&target.kernel_id)
                            .await;
                    }
                    return Ok(());
                }
                other => other?,
            };
            match result {
                ControlPlaneResponse::Machine {
                    allocation_ref: observed,
                    state,
                    ..
                } if observed == allocation_ref => {
                    if matches!(state.as_str(), "deleted" | "released") {
                        if let (Some(router), Some(target)) = (&self.job_router, &kernel_target) {
                            router
                                .kernel_gateway()
                                .forget_job_machine(&target.kernel_id)
                                .await;
                        }
                        return Ok(());
                    }
                    if state == "failed" {
                        return Err(acquisition_error("job_cleanup_failed", "The remote job ended but its machine could not be deleted; cleanup will need a retry"));
                    }
                }
                _ => {
                    return Err(acquisition_error(
                        "control_plane_binding_invalid",
                        "Cleanup returned another allocation",
                    ))
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    pub(super) async fn job_compute_started(
        &self,
        machine: &JobMachine,
    ) -> Result<(), DaemonError> {
        let Some(class) = &machine.class else {
            return Ok(());
        };
        self.job_compute_cleanup_request(&ControlPlaneRequest::JobStarted {
            allocation_ref: class.allocation_ref.clone(),
            capability_revision: class.capability_revision.clone(),
        })
        .await?;
        Ok(())
    }
    async fn job_compute_cleanup_request(
        &self,
        request: &ControlPlaneRequest,
    ) -> Result<ControlPlaneResponse, DaemonError> {
        let config = self.owned.config_projection.snapshot();
        let profile = crate::runtime::cloud_relay_control::active_cloud_profile(&config)
            .ok_or_else(|| {
                acquisition_error(
                    "control_plane_unavailable",
                    "Reconnect the kernel's machine service to release its job worker",
                )
            })?;
        let credential = profile
            .kernel_credential
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                acquisition_error(
                    "control_plane_unavailable",
                    "The machine service enrollment is unavailable",
                )
            })?;
        let response = crate::runtime::control_plane::post_cloud_control_plane(
            profile.api_url.clone(),
            serde_json::json!({"accountId":profile.account_id,"kernelCredential":credential,"request":request}),
        )
        .await
        .map(|reply| reply.response);
        if let Ok(ControlPlaneResponse::Machine {
            allocation_ref,
            state,
            ..
        }) = &response
        {
            self.observe_acquired_machine(allocation_ref, state, crate::session::unix_epoch_ms());
        }
        response
    }
}

pub(super) fn is_removed_machine_state(state: &str) -> bool {
    matches!(state, "deleting" | "deleted" | "released" | "failed")
}
