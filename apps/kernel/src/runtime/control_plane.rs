//! Optional connected service operations; no catalog, policy or compute vendor lives here.
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::local::{
    ControlPlaneRequest, ControlPlaneResponse, LocalDaemonResponse, MachineAcquisitionRequest,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::state::KernelRuntimeState;

/// What Cloud's control-plane route receives; the owner's kernel enrollment is the credential.
pub(crate) fn cloud_request_body(
    account_id: &str,
    credential: &str,
    request: impl serde::Serialize,
) -> serde_json::Value {
    serde_json::json!({"accountId": account_id, "kernelCredential": credential, "request": request})
}

/// The order's named logins as the account check and the later transfer select them.
fn login_selection(
    logins: &[crate::local::MachineLogin],
) -> crate::local::ProviderAccountTransferSelection {
    if logins.is_empty() {
        return crate::local::ProviderAccountTransferSelection::None;
    }
    crate::local::ProviderAccountTransferSelection::Selected {
        accounts: logins
            .iter()
            .map(|login| crate::local::ProviderAccountTransferProfile {
                provider: login.provider.clone(),
                account_profile: login.account_profile.clone(),
            })
            .collect(),
    }
}

/// Decoded Cloud `/control-plane` response plus internal agent `request_id` correlation fields
/// stripped before the response crosses the local daemon protocol (`LocalDaemonResponse`).
pub(crate) struct CloudControlPlaneReply {
    pub(crate) response: ControlPlaneResponse,
    pub(crate) machine_request_id: Option<String>,
    pub(crate) machine_row_request_ids: std::collections::HashMap<String, String>,
}

fn decode_cloud_control_plane_response(
    mut raw: serde_json::Value,
) -> Result<CloudControlPlaneReply, DaemonError> {
    let mut machine_request_id = None;
    let mut machine_row_request_ids = std::collections::HashMap::new();
    if let Some(obj) = raw.as_object_mut() {
        match obj.get("kind").and_then(|value| value.as_str()) {
            Some("machine") => {
                machine_request_id = obj
                    .remove("request_id")
                    .and_then(|value| value.as_str().map(str::to_string));
            }
            Some("machines") => {
                if let Some(rows) = obj.get_mut("machines").and_then(|v| v.as_array_mut()) {
                    for row in rows {
                        if let Some(row_obj) = row.as_object_mut() {
                            if let (Some(alloc), Some(req_id)) = (
                                row_obj
                                    .get("allocation_ref")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string),
                                row_obj
                                    .remove("request_id")
                                    .and_then(|v| v.as_str().map(str::to_string)),
                            ) {
                                machine_row_request_ids.insert(alloc, req_id);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let response: ControlPlaneResponse =
        serde_json::from_value(raw).map_err(|error| DaemonError::RelayTransport {
            operation: "connected control plane",
            code: "control_plane_invalid_response".into(),
            retryable: false,
            message: format!("The connected service returned an unreadable response: {error}"),
        })?;
    Ok(CloudControlPlaneReply {
        response,
        machine_request_id,
        machine_row_request_ids,
    })
}

pub(crate) async fn post_cloud_control_plane(
    api_url: String,
    body: serde_json::Value,
) -> Result<CloudControlPlaneReply, DaemonError> {
    let raw = crate::runtime::cloud_api_client::post_cloud_json::<serde_json::Value>(
        api_url,
        "/control-plane",
        body,
    )
    .await?;
    decode_cloud_control_plane_response(raw)
}

pub(crate) async fn kernel_was_released(config: &DaemonConfig, kernel_id: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct ReleaseStatus {
        released: bool,
    }

    let Some(profile) = crate::runtime::cloud_relay_control::active_cloud_profile(config) else {
        return false;
    };
    let Some(credential) = profile.kernel_credential.as_deref() else {
        return false;
    };
    crate::runtime::cloud_api_client::post_cloud_json_with_timeout::<ReleaseStatus>(
        profile.api_url.clone(),
        "/control-plane",
        cloud_request_body(
            &profile.account_id,
            credential,
            serde_json::json!({"action": "released_kernel", "kernel_id": kernel_id}),
        ),
        std::time::Duration::from_secs(2),
    )
    .await
    .is_ok_and(|status| status.released)
}

/// Machine acquisition for the kernel owner or an agent acting for them through a grant: the same
/// acquisition path the agent's `chariox.machines.*` tools take, one control-plane request at a time.
pub(crate) async fn execute_acquire(
    config: &DaemonConfig,
    state: &KernelRuntimeState,
    command: &KernelCommand,
    gateway: &crate::runtime::kernel_gateway::KernelGateway,
    request: &MachineAcquisitionRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    // Owner and grant holders acquire as the owner, so a retry from another process finds its request.
    let key = format!("owner:{}", state.kernel_owner_user_id());
    // The no-ask limits are the kernel's own: who asks decides whether a raise needs the person.
    let caller = state.agent_caller(command)?;
    let result = state
        .machine_acquire(&key, request.clone(), caller, |request, _| async move {
            match execute(config, state, command, gateway, &request).await? {
                LocalDaemonResponse::ControlPlane { result } => Ok(result),
                _ => Err(unavailable(
                    "control_plane_binding_invalid",
                    "The connected service returned another response type",
                )),
            }
        })
        .await?;
    Ok(LocalDaemonResponse::MachineAcquisition { result })
}

struct PendingAcquisitionHold<'a> {
    state: &'a KernelRuntimeState,
    hold: Option<crate::runtime::state::AcquisitionHold>,
}

impl<'a> PendingAcquisitionHold<'a> {
    fn new(state: &'a KernelRuntimeState) -> Self {
        Self { state, hold: None }
    }

    fn set(&mut self, hold: crate::runtime::state::AcquisitionHold) {
        self.hold = Some(hold);
    }

    fn take(&mut self) -> Option<crate::runtime::state::AcquisitionHold> {
        self.hold.take()
    }
}

impl Drop for PendingAcquisitionHold<'_> {
    fn drop(&mut self) {
        if let Some(hold) = self.hold.take() {
            self.state.withdraw_acquisition(hold);
        }
    }
}

pub(crate) async fn execute(
    config: &DaemonConfig,
    state: &KernelRuntimeState,
    command: &KernelCommand,
    gateway: &crate::runtime::kernel_gateway::KernelGateway,
    request: &ControlPlaneRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let _machines_read_after = crate::runtime::cloud_machine_notices::after(request);
    let mut request = request;
    let replayed: ControlPlaneRequest;
    let capabilities = matches!(request, ControlPlaneRequest::Capabilities {});
    // People use their authenticated owner connection; agents use the same process-bound
    // grant as Rooms, exec and the gateway. A Room bearer alone spends no enrollment.
    let request_shape = crate::local::LocalDaemonRequest::ControlPlane(request.clone());
    let grant = command.external_grant_id();
    if let Some(grant) = &grant {
        state.authorize_external_request(grant, &request_shape)?;
    } else if let Some(reach) = command.reach_caller_id() {
        state.authorize_gateway_request(&reach, &request_shape)?;
    } else if !crate::runtime::cloud_relay_authorization::kernel_cloud_owner(config, command) {
        return Err(unavailable(
            "control_plane_grant_required",
            "Use the kernel owner or the owner's Chariox access grant for machine requests",
        ));
    }
    let profile = crate::runtime::cloud_relay_control::active_cloud_profile(config);
    let credential = profile
        .and_then(|p| p.kernel_credential.as_deref())
        .filter(|c| !c.is_empty());
    let (Some(profile), Some(credential)) = (profile, credential) else {
        return if capabilities {
            Ok(LocalDaemonResponse::ControlPlane {
                result: ControlPlaneResponse::Capabilities {
                    machine_allocation: None,
                },
            })
        } else {
            Err(unavailable(
                "control_plane_unavailable",
                "This kernel has no connected machine service",
            ))
        };
    };
    let with_approval: ControlPlaneRequest;
    if matches!(request, ControlPlaneRequest::SetLimits { .. }) {
        // An agent's change of the account limits is the kernel's to authorize, whatever path it
        // took here: a lower goes straight on, a raise needs the person's exact named /sudo.
        let read = || async {
            let answer = crate::runtime::cloud_api_client::post_cloud_json::<ControlPlaneResponse>(
                profile.api_url.clone(),
                "/control-plane",
                cloud_request_body(
                    &profile.account_id,
                    credential,
                    &ControlPlaneRequest::Limits {},
                ),
            )
            .await?;
            crate::runtime::state::machine_acquisition::limits::AccountLimits::from_response(
                &answer,
            )
            .ok_or_else(|| {
                unavailable(
                    "control_plane_binding_invalid",
                    "The connected service returned another response type",
                )
            })
        };
        if state.agent_caller(command)?.is_some() {
            let current = read().await?;
            let approval = state
                .authorize_account_change(command, &current, request)
                .await?;
            if let Some(approval) = approval {
                // The named approval still applies only to the same limit values, currency and version.
                if !read().await?.same_limits(&current) {
                    return Err(crate::runtime::state::machine_acquisition::limits::stale_limits());
                }
                if let ControlPlaneRequest::SetLimits {
                    expected_version,
                    machines_at_once,
                    spend_per_day_micros,
                    ..
                } = request
                {
                    with_approval = ControlPlaneRequest::SetLimits {
                        expected_version: *expected_version,
                        machines_at_once: *machines_at_once,
                        spend_per_day_micros: *spend_per_day_micros,
                        approval: Some(approval),
                    };
                    request = &with_approval;
                }
            }
        }
    }
    let mut acquisition_hold = PendingAcquisitionHold::new(state);
    let mut approval_guard = None;
    let check_still_allowed = |req: &ControlPlaneRequest| -> Result<(), DaemonError> {
        if let Some(grant) = &grant {
            state.authorize_external_request(grant, &request_shape)?;
        } else if let Some(reach) = command.reach_caller_id() {
            state.authorize_gateway_request(&reach, &request_shape)?;
        }
        if let (ControlPlaneRequest::AcquireJob { job_ref, .. }, Some(job_id)) =
            (req, command.caller.caller_id.strip_prefix("job:"))
        {
            let (room, agent, owner) = state.job_acquisition_subject(job_id)?;
            if job_ref != job_id
                || command.session_id.as_deref() != Some(room.as_str())
                || command.agent_id.as_deref() != Some(agent.as_str())
                || command.caller.metaagent_id.as_deref() != Some(agent.as_str())
                || command.caller.user_id.as_deref() != Some(owner.as_str())
            {
                return Err(unavailable(
                    "control_plane_binding_invalid",
                    "The accepted job no longer matches its Room, agent and owner",
                ));
            }
        }
        Ok(())
    };
    let mut claimed_first_posting = false;
    if matches!(
        request,
        ControlPlaneRequest::Acquire { .. } | ControlPlaneRequest::AcquireJob { .. }
    ) {
        // A machine acquired without asking that ended elsewhere frees its place before the limits
        // apply. Only machines accepted before the list is sent are settled by it.
        let expected = state.acquired_machines_to_reconcile();
        if !expected.is_empty() {
            if let ControlPlaneResponse::Machines { machines, .. } = post_cloud_control_plane(
                profile.api_url.clone(),
                cloud_request_body(
                    &profile.account_id,
                    credential,
                    &ControlPlaneRequest::List {},
                ),
            )
            .await?
            .response
            {
                state.reconcile_acquired_machines(&expected, &machines);
            }
        }
        let offered = post_cloud_control_plane(
            profile.api_url.clone(),
            cloud_request_body(
                &profile.account_id,
                credential,
                &ControlPlaneRequest::Capabilities {},
            ),
        )
        .await
        // A Cloud code on an acquire's error is the service's answer to that acquire, and the
        // refusal the agent reads names it. This answer is not about the acquire, so it passes on
        // without its code.
        .map_err(|error| DaemonError::RelayTransport {
            operation: "connected control plane",
            code: "control_plane_offer_unavailable".into(),
            retryable: true,
            message: format!(
                "The connected service did not return its machine offer, so this try was not sent; retry it: {error}"
            ),
        })?
        .response;
        let ControlPlaneResponse::Capabilities { machine_allocation } = offered else {
            return Err(unavailable(
                "control_plane_binding_invalid",
                "The connected service did not return its machine offer",
            ));
        };
        // The owner's limits for acquiring without asking never exceed the account's: read them fresh
        // when that matters. A service that has no account limits bounds nothing.
        let bound = if state.no_ask_enabled()
            && machine_allocation
                .as_ref()
                .is_some_and(|capability| capability.actions.iter().any(|a| a == "limits"))
        {
            match crate::runtime::cloud_api_client::post_cloud_json::<ControlPlaneResponse>(
                profile.api_url.clone(),
                "/control-plane",
                cloud_request_body(
                    &profile.account_id,
                    credential,
                    &ControlPlaneRequest::Limits {},
                ),
            )
            .await
            .ok()
            .as_ref()
            .and_then(
                crate::runtime::state::machine_acquisition::limits::AccountLimits::from_response,
            ) {
                Some(limits) => {
                    crate::runtime::state::machine_acquisition::limits::AccountBound::Limits(limits)
                }
                None => crate::runtime::state::machine_acquisition::limits::AccountBound::Unread,
            }
        } else {
            crate::runtime::state::machine_acquisition::limits::AccountBound::None
        };
        let approval = state
            .approve_machine_acquisition_within(
                command,
                request,
                machine_allocation.as_ref(),
                &bound,
            )
            .await?;
        approval_guard = state.machine_approval_guard(command, request);
        // The approved request goes again as the approved one, and the service refuses it unless
        // it holds that request.
        if let crate::runtime::state::Approval::Replay {
            capability_revision,
        } = &approval
        {
            replayed = request.with_capability_revision(capability_revision);
            request = &replayed;
        }
        if let crate::runtime::state::Approval::WithoutAsking(hold) = approval {
            acquisition_hold.set(hold);
        }
        check_still_allowed(request)?;
        // Row 582: bind portability preflight and any Vault unlock interaction to a NEW acquisition
        // BEFORE paying for the machine, so non-portable logins or a closed Vault refuse up front
        // and carry the exact acquiring Room + launch_id into the automatic login transfer.
        // Only skip new-acquisition preflight when Cloud has already accepted `request_id` (proven by a
        // prior accepted record or read-only `List` lookup); never skip preflight on concurrent
        // without-asking attempts or requests that failed before reaching Cloud.
        if let ControlPlaneRequest::Acquire {
            request_id,
            class_id,
            region,
            logins,
            ..
        } = request
        {
            let prior_acquire = state.prior_agent_acquire_attempt(request_id);
            // Every preflight gets its own unique launch_id so two Rooms entering preflight
            // concurrently before either posts can never overwrite each other's Vault carry-hold
            // command; `record_agent_acquire_posting` persists the winning Room's launch_id.
            let attempt_launch_id =
                format!("agent-acquire:{request_id}:{:016x}", rand::random::<u64>());
            let cloud_already_accepted = match prior_acquire.as_ref() {
                Some(attempt)
                    if attempt.state == "accepted" && attempt.allocation_ref.is_some() =>
                {
                    true
                }
                Some(_) => {
                    let listed = post_cloud_control_plane(
                        profile.api_url.clone(),
                        cloud_request_body(
                            &profile.account_id,
                            credential,
                            &ControlPlaneRequest::List {},
                        ),
                    )
                    .await?;
                    listed
                        .machine_row_request_ids
                        .values()
                        .any(|id| id == request_id)
                }
                None => false,
            };
            if !cloud_already_accepted {
                crate::runtime::provider_account_portability::execute_authorized_preflight(
                    state,
                    config,
                    state.provider_account_profile_registry(),
                    command,
                    &crate::local::PreflightProviderAccountPortabilityRequest {
                        provider_accounts: login_selection(logins),
                        kernel_context:
                            crate::managed_context::package::ManagedContextKernelSelection::Empty,
                        launch_id: Some(attempt_launch_id.clone()),
                    },
                )
                .await?;
                // Recheck grant / Reach authorization immediately before posting the paid
                // Cloud request in case authority was revoked while the Vault unlock card waited.
                check_still_allowed(request)?;
                claimed_first_posting = state.record_agent_acquire_posting(
                    request_id,
                    command.session_id.as_deref(),
                    &attempt_launch_id,
                    class_id.as_deref(),
                    region.as_deref(),
                );
            }
        }
    }
    if let Some(guard) = approval_guard.as_mut() {
        guard.posting();
    }
    let send = post_cloud_control_plane(
        profile.api_url.clone(),
        cloud_request_body(&profile.account_id, credential, request),
    );
    let sent_reply = match acquisition_hold.take() {
        // The service's answer settles the admitted request even when its caller is cancelled.
        Some(hold) => {
            let state = state.clone();
            tokio::spawn(async move {
                match send.await {
                    Ok(reply) => {
                        let settled = state.settle_acquisition(hold, Ok(reply.response))?;
                        Ok(CloudControlPlaneReply {
                            response: settled,
                            machine_request_id: reply.machine_request_id,
                            machine_row_request_ids: reply.machine_row_request_ids,
                        })
                    }
                    Err(error) => {
                        let settled = state.settle_acquisition(hold, Err(error))?;
                        Ok(CloudControlPlaneReply {
                            response: settled,
                            machine_request_id: None,
                            machine_row_request_ids: std::collections::HashMap::new(),
                        })
                    }
                }
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "control_plane.acquire",
                message: error.to_string(),
            })?
        }
        None => send.await,
    };
    if let (ControlPlaneRequest::Acquire { request_id, .. }, Err(error)) = (request, &sent_reply) {
        if claimed_first_posting && crate::runtime::cloud_api_client::cloud_error_is_refusal(error)
        {
            state.record_agent_acquire_refused(request_id);
        }
    }
    // The owner's approved request has reached the service, whatever it answered.
    state.machine_approval_sent(command, request);
    if let Ok(CloudControlPlaneReply {
        response:
            ControlPlaneResponse::Machine {
                allocation_ref,
                state: machine,
                ..
            },
        ..
    }) = &sent_reply
    {
        state.observe_acquired_machine(allocation_ref, machine, crate::session::unix_epoch_ms());
    }
    let limits_request = matches!(
        request,
        ControlPlaneRequest::Limits {} | ControlPlaneRequest::SetLimits { .. }
    );
    let reply = sent_reply.map_err(|error| {
        match crate::runtime::cloud_api_client::cloud_error_code(&error) {
            // The service's own words about the limits (who may change them, a stale version) stand.
            _ if limits_request => error,
            Some(
                "authorization_denied" | "session_invalid" | "client_revoked" | "identity_revoked",
            ) => unavailable(
                "control_plane_authorization_denied",
                "Check this kernel's owner enrollment and refresh machine capabilities",
            ),
            _ => error,
        }
    })?;
    let machine_request_id = reply.machine_request_id;
    let machine_row_request_ids = reply.machine_row_request_ids;
    let mut result = reply.response;
    let response_matches = matches!(
        (&result, request),
        (
            ControlPlaneResponse::JobCancelled { .. },
            ControlPlaneRequest::CancelJob { .. }
        ) | (
            ControlPlaneResponse::ContextTransfer { .. },
            ControlPlaneRequest::ContextTransfer { .. }
        ) | (
            ControlPlaneResponse::Capabilities { .. },
            ControlPlaneRequest::Capabilities {}
        ) | (
            ControlPlaneResponse::Machines { .. },
            ControlPlaneRequest::List {}
        ) | (
            ControlPlaneResponse::Limits { .. },
            ControlPlaneRequest::Limits {} | ControlPlaneRequest::SetLimits { .. }
        )
    ) || (matches!(result, ControlPlaneResponse::Machine { .. })
        && !matches!(
            request,
            ControlPlaneRequest::Capabilities {}
                | ControlPlaneRequest::List {}
                | ControlPlaneRequest::CancelJob { .. }
                | ControlPlaneRequest::Limits {}
                | ControlPlaneRequest::SetLimits { .. }
                | ControlPlaneRequest::ContextTransfer { .. }
        ));
    if !response_matches {
        return Err(unavailable(
            "control_plane_binding_invalid",
            "The connected service returned another response type",
        ));
    }
    match (&result, request) {
        (
            ControlPlaneResponse::Machine {
                allocation_ref,
                state: machine_state,
                purpose,
                ..
            },
            ControlPlaneRequest::Acquire { request_id, .. },
        ) if purpose.as_deref() != Some("offload_job") => {
            state.recover_agent_install_context(
                allocation_ref,
                Some(request_id),
                command.session_id.as_deref(),
            );
            state.spawn_acquired_machine_install_watcher(
                allocation_ref.clone(),
                machine_state.clone(),
                profile.api_url.clone(),
                profile.account_id.clone(),
                credential.to_string(),
            );
        }
        (
            ControlPlaneResponse::Machine {
                allocation_ref,
                state: machine_state,
                purpose,
                ..
            },
            ControlPlaneRequest::Get { .. },
        ) if purpose.as_deref() != Some("offload_job") => {
            state.recover_agent_install_context(
                allocation_ref,
                machine_request_id.as_deref(),
                None,
            );
            if crate::runtime::agent_machine_install::is_pre_ready_install_state(machine_state)
                || (machine_state == "ready"
                    && state.pending_agent_install_ticket(allocation_ref).is_some())
            {
                state.spawn_acquired_machine_install_watcher(
                    allocation_ref.clone(),
                    machine_state.clone(),
                    profile.api_url.clone(),
                    profile.account_id.clone(),
                    credential.to_string(),
                );
            }
        }
        (ControlPlaneResponse::Machines { machines, .. }, ControlPlaneRequest::List {}) => {
            state.watch_awaiting_machines(
                machines,
                &machine_row_request_ids,
                &profile.api_url,
                &profile.account_id,
                credential,
            );
        }
        _ => {}
    }
    if let ControlPlaneResponse::Machine {
        allocation_ref,
        kernel_target,
        access_state,
        access_reason,
        state: machine_state,
        purpose,
        ..
    } = &mut result
    {
        let expected = match request {
            ControlPlaneRequest::Get { allocation_ref }
            | ControlPlaneRequest::JobStarted { allocation_ref, .. }
            | ControlPlaneRequest::Release { allocation_ref, .. }
            | ControlPlaneRequest::Start { allocation_ref, .. }
            | ControlPlaneRequest::Stop { allocation_ref, .. }
            | ControlPlaneRequest::StartSavedState { allocation_ref, .. }
            | ControlPlaneRequest::DeleteSavedState { allocation_ref, .. } => Some(allocation_ref),
            _ => None,
        };
        if expected.is_some_and(|expected| expected != allocation_ref)
            || kernel_target.as_ref().is_some_and(|t| {
                t.relay_realm_id != profile.realm_id
                    || t.key_thumbprint.len() != 64
                    || !t.key_thumbprint.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return Err(unavailable(
                "control_plane_binding_invalid",
                "The connected service returned another machine or realm",
            ));
        }
        *access_state = "pending".into();
        if !matches!(machine_state.as_str(), "deleting" | "deleted" | "failed") {
            *access_reason = None;
        }
        let can_probe_target = machine_state == "ready"
            || (purpose.as_deref() != Some("offload_job")
                && matches!(machine_state.as_str(), "bootstrapping" | "awaiting_context"));
        if let Some(target) = kernel_target.as_ref().filter(|_| can_probe_target) {
            let grant = grant
                .or_else(|| command.reach_caller_id())
                .or_else(|| {
                    crate::runtime::cloud_relay_authorization::kernel_cloud_owner(config, command)
                        .then(|| {
                            format!(
                                "{}{}",
                                crate::runtime::state::reach::OWNER_GRANT_PREFIX,
                                state.kernel_owner_user_id()
                            )
                        })
                })
                .unwrap_or_else(|| {
                    let user_id = command
                        .caller
                        .user_id
                        .as_deref()
                        .unwrap_or(crate::session::DEFAULT_LOCAL_USER_ID);
                    format!(
                        "{}{user_id}",
                        crate::runtime::state::reach::OWNER_GRANT_PREFIX
                    )
                });
            let origin = state.gateway_origin(&grant).ok_or_else(|| {
                unavailable(
                    "kernel_access_ended",
                    "The machine caller's kernel access ended",
                )
            })?;
            let attached = if purpose.as_deref() == Some("offload_job") {
                gateway
                    .attach_job_machine(
                        target,
                        &origin,
                        &format!("{}:machine-access", command.command_id),
                    )
                    .await
            } else {
                gateway
                    .attach_machine(
                        target,
                        &origin,
                        &format!("{}:machine-access", command.command_id),
                    )
                    .await
            };
            match attached {
                Ok(()) => {
                    *access_state = "available".into();
                    *machine_state = "ready".into();
                    *access_reason = None;
                }
                Err(error) if machine_state == "ready" => {
                    *access_reason = Some(error.code().to_string());
                }
                Err(_) => {}
            }
        }
        // The service tracks compute lifecycle. A ready response also requires verified access
        // to the kernel, which can disappear independently of the compute instance.
        if machine_state == "ready" && access_state != "available" {
            *machine_state = "reconnecting".into();
            access_reason.get_or_insert_with(|| "kernel_target_unverified".into());
        }
    }
    Ok(LocalDaemonResponse::ControlPlane { result })
}

/// An acquisition by an agent names its room and agent, so the service lists the machine under them.
/// The name comes from the kernel's own record of the caller, never from the request.
fn unavailable(code: &str, message: &str) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "connected control plane",
        code: code.into(),
        retryable: false,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn mp08_mp11_self_hosted_discovery_is_empty_and_membership_cannot_spend() {
        let config = DaemonConfig::for_tests();
        let app = crate::test_support::bootstrap_authenticated_app(config.clone()).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            4,
        );
        let state = router.runtime_state();
        let request =
            crate::local::LocalDaemonRequest::ControlPlane(ControlPlaneRequest::Capabilities {});
        let mut command = KernelCommand::from_local_request("discover", None, None, &request);
        let result = execute(
            &config,
            &state,
            &command,
            router.kernel_gateway(),
            &ControlPlaneRequest::Capabilities {},
        )
        .await
        .unwrap();
        assert!(matches!(
            result,
            LocalDaemonResponse::ControlPlane {
                result: ControlPlaneResponse::Capabilities {
                    machine_allocation: None
                }
            }
        ));
        let acquire = ControlPlaneRequest::Acquire {
            capability_revision: "forged".into(),
            request_id: "one".into(),
            class_id: None,
            region: None,
            timeout_s: None,
            logins: Vec::new(),
        };
        let error = execute(&config, &state, &command, router.kernel_gateway(), &acquire)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("control_plane_unavailable"),
            "the owner reaches the connected-service boundary without a separate agent grant: {error}"
        );
        command.source = crate::runtime::command::KernelCommandSource::RelayClient;
        command.caller.caller_kind = crate::runtime::command::KernelCallerKind::RemoteClient;
        command.caller.user_id = Some("another-user".into());
        let error = execute(&config, &state, &command, router.kernel_gateway(), &acquire)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("control_plane_grant_required"));
    }

    // Cloud's route test sends this file, so what Cloud accepts is what the kernel builds.
    #[test]
    fn the_acquire_request_matches_the_shared_contract() {
        let request = ControlPlaneRequest::Acquire {
            capability_revision: "a".repeat(128),
            request_id: "kernel-acquire-1".into(),
            class_id: None,
            region: None,
            timeout_s: Some(300),
            logins: Vec::new(),
        };
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/cloud-contract/agent-acquire-request.json"
        ))
        .unwrap();
        assert_eq!(
            cloud_request_body("account-1", "kcred_synthetic", &request),
            fixture
        );
    }

    #[test]
    fn decodes_cloud_acquire_get_release_and_list_responses_with_request_id() {
        // Shared wire fixture verified against Cloud's real Fastify HTTP `/control-plane` route
        // in `chariox-cloud` (`apps/api/src/managed-environments/control-plane-http.test.ts`).
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../fixtures/control-plane-agent-machine-responses.json"
        ))
        .expect("parse shared Cloud /control-plane response fixture");

        for (action, expected_state, expected_revision) in [
            ("acquire", "creating", 1u64),
            ("get", "ready", 1u64),
            ("release", "deleted", 2u64),
        ] {
            let decoded = decode_cloud_control_plane_response(fixture[action].clone())
                .unwrap_or_else(|e| panic!("HTTP {action} response must decode: {e}"));
            assert_eq!(
                decoded.machine_request_id.as_deref(),
                Some("req-contract-1"),
                "{action} response preserves agent request_id internally"
            );
            assert!(
                matches!(
                    decoded.response,
                    ControlPlaneResponse::Machine {
                        ref allocation_ref,
                        ref state,
                        revision,
                        ..
                    } if allocation_ref == "env-contract-1"
                        && state == expected_state
                        && revision == expected_revision
                ),
                "unexpected decoded {action} response: {:?}",
                decoded.response
            );
        }

        let decoded_list = decode_cloud_control_plane_response(fixture["list"].clone())
            .expect("HTTP list response carrying per-row request_id must decode");
        assert_eq!(
            decoded_list
                .machine_row_request_ids
                .get("env-contract-1")
                .map(String::as_str),
            Some("req-contract-1")
        );
        assert!(matches!(
            decoded_list.response,
            ControlPlaneResponse::Machines { ref machines, .. }
                if machines.len() == 1 && machines[0].allocation_ref == "env-contract-1"
        ));
    }
}
