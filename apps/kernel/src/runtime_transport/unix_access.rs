// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! OS admission and grant checks for the Unix websocket transport.
use super::*;
use crate::runtime::command::KernelCaller;
use crate::runtime::kernel_access::{process::ProcessIdentity, Refusal};

/// Local Unix-socket header carrying a covered scheduled job credential.
/// Accepted only over `ws+unix://` alongside same-UID `SO_PEERCRED`; rejected on TCP.
pub(super) const ACCESS_JOB_HEADER: &str = "x-chariox-access-job";
const MAX_ACCESS_JOB_HEADER_BYTES: usize = 256;

pub(super) async fn admit_frame(
    connection: &IncomingConnection<'_>,
    peer: &ProcessIdentity,
    frame: &KernelIncomingFrame,
) -> Result<KernelCaller, ()> {
    let IncomingConnection {
        runtime,
        router,
        inbound_request_admission,
        connection_inbound_request_permits,
        outgoing_tx,
        close_tx,
        close_requested,
        access_job_token,
        bound_grant,
        ..
    } = *connection;

    let runtime_state = router.runtime_state();
    // Status reads only the caller's own chain (or covered job credential), so every local peer may ask.
    if let KernelIncomingFrame::Request {
        request_id,
        request: crate::local::LocalDaemonRequest::GetKernelAccessStatus(request),
        kernel: None,
        ..
    } = frame
    {
        let (response, error) = match runtime_state.kernel_access_status_with_job(
            peer,
            request.holder_pid,
            access_job_token,
        ) {
            Ok(mut status) => {
                router
                    .populate_kernel_access_covered_kernels(&mut status)
                    .await;
                (
                    Some(
                        serde_json::to_value(
                            crate::local::LocalDaemonResponse::KernelAccessStatus { status },
                        )
                        .unwrap(),
                    ),
                    None,
                )
            }
            Err(e) => (None, Some(access_transport_error(&e))),
        };
        let _ = try_send_outgoing_frame(
            outgoing_tx,
            close_tx,
            close_requested,
            &runtime.transport_health,
            KernelOutgoingFrame::Response {
                kernel: None,
                request_id: request_id.clone(),
                response: Box::new(response),
                error,
            },
            None,
            None,
        );
        return Err(());
    }
    let bound = bound_grant.lock().expect("bound grant poisoned").clone();
    // Row 405: an owner's agent acts with the owner's authority; a /sudo window adds nothing
    // for agents, so its shell never takes the narrower sudo path.
    let owners_agent = runtime_state.reach_for_peer(peer).is_ok();
    let sudo = if !owners_agent && bound.as_deref().is_none_or(|id| id.starts_with("sudo:")) {
        runtime_state
            .sudo_for_peer(peer)
            .ok()
            .filter(|turn| bound.as_ref().is_none_or(|id| id == &turn.entry_id))
    } else {
        None
    };
    if let Some(turn) = sudo {
        let verdict = match frame {
            KernelIncomingFrame::Request {
                kernel: Some(_),
                request,
                ..
            } => runtime_state
                .authorize_gateway_request(&turn.entry_id, request)
                .map_err(|error| Refusal::of(&error)),
            KernelIncomingFrame::Subscribe {
                kernel: Some(_), ..
            } => Ok(()),
            KernelIncomingFrame::Request { request, .. } => runtime_state
                .authorize_sudo_request(&turn.entry_id, request)
                .map(|_| ())
                .map_err(|error| Refusal::of(&error)),
            KernelIncomingFrame::Subscribe {
                session_id,
                attachment_id,
                subscription_scope,
                ..
            } => (session_id == &turn.session_id
                && runtime_state
                    .attachment_owner_user_id(attachment_id)
                    .await
                    .is_ok_and(|owner| {
                        runtime_state.acts_for_owner(session_id, &turn.owner_user_id, &owner)
                    })
                && kernel_subscription_scope(subscription_scope.as_deref())
                    == KernelSubscriptionScope::Session
                && router
                    .session_id_for_attachment_access(attachment_id)
                    .as_deref()
                    == Some(session_id.as_str()))
            .then_some(())
            .ok_or(Refusal::NotCovered),
            KernelIncomingFrame::Unsubscribe { .. } => Ok(()),
        };
        if let Err(refusal) = verdict {
            // Refused sudo operations must not fall back to an external grant or
            // raise an access popup through the unauthenticated admission path.
            deny_frame(
                runtime,
                outgoing_tx,
                close_tx,
                close_requested,
                frame,
                refusal,
                peer,
            );
            return Err(());
        }
        bound_grant
            .lock()
            .expect("bound grant poisoned")
            .get_or_insert_with(|| turn.entry_id.clone());
        let mut caller = router
            .local_command_caller(
                KernelCommandSource::LocalIpc,
                KernelConnectionClass::KernelAgent,
            )
            .await;
        caller.caller_id = turn.entry_id;
        caller.user_id = Some(turn.owner_user_id);
        return Ok(caller);
    }
    // A covered process names a background process: the covering needs this socket's OS peer.
    // Before the owner's-agent branch: that agent covers its own background process too (row 776).
    if let KernelIncomingFrame::Request {
        request_id,
        request: crate::local::LocalDaemonRequest::CoverKernelAccessProcess(request),
        kernel: None,
        ..
    } = frame
    {
        let covered = {
            let mut binding = bound_grant.lock().expect("bound grant poisoned");
            let from_job_only = is_job_token_only(&runtime_state, peer, access_job_token);
            if from_job_only {
                Err(Refusal::CoverFromJob.error())
            } else {
                let covered =
                    runtime_state.cover_kernel_access_process(peer, binding.as_deref(), request);
                if let Ok((grant_id, _)) = &covered {
                    binding.get_or_insert_with(|| grant_id.clone());
                }
                covered
            }
        };
        let (response, error) = match covered {
            Ok((grant_id, process)) => (
                Some(
                    serde_json::to_value(crate::local::LocalDaemonResponse::KernelAccessCovered {
                        grant_id,
                        process,
                    })
                    .unwrap(),
                ),
                None,
            ),
            Err(e) => (
                None,
                Some(match Refusal::exact(&e) {
                    Some(refusal) => refusal.transport_error_for(peer.pid),
                    None => map_kernel_error(&e),
                }),
            ),
        };
        let _ = try_send_outgoing_frame(
            outgoing_tx,
            close_tx,
            close_requested,
            &runtime.transport_health,
            KernelOutgoingFrame::Response {
                kernel: None,
                request_id: request_id.clone(),
                response: Box::new(response),
                error,
            },
            None,
            None,
        );
        return Err(());
    }
    // Row 819: an OS-covered agent covers a scheduled job (launchd, cron, systemd timer).
    // A covered scheduled job cannot recursively cover another job.
    if let KernelIncomingFrame::Request {
        request_id,
        request: crate::local::LocalDaemonRequest::CoverKernelAccessJob(request),
        kernel: None,
        ..
    } = frame
    {
        let covered = {
            let mut binding = bound_grant.lock().expect("bound grant poisoned");
            if is_job_token_only(&runtime_state, peer, access_job_token) {
                Err(Refusal::CoverFromJob.error())
            } else {
                let covered =
                    runtime_state.cover_kernel_access_job(peer, binding.as_deref(), request);
                if let Ok((grant_id, _)) = &covered {
                    binding.get_or_insert_with(|| grant_id.clone());
                }
                covered
            }
        };
        let (response, error) = match covered {
            Ok((grant_id, job)) => (
                Some(
                    serde_json::to_value(
                        crate::local::LocalDaemonResponse::KernelAccessJobCovered { grant_id, job },
                    )
                    .unwrap(),
                ),
                None,
            ),
            Err(e) => (
                None,
                Some(match Refusal::exact(&e) {
                    Some(refusal) => refusal.transport_error_for(peer.pid),
                    None => map_kernel_error(&e),
                }),
            ),
        };
        let _ = try_send_outgoing_frame(
            outgoing_tx,
            close_tx,
            close_requested,
            &runtime.transport_health,
            KernelOutgoingFrame::Response {
                kernel: None,
                request_id: request_id.clone(),
                response: Box::new(response),
                error,
            },
            None,
            None,
        );
        return Err(());
    }
    // Row 405: the owner's agent, from its own shell (or a scheduled job it covered), has
    // the owner's authority here and, with --kernel, on the owner's other kernels.
    // Only payments and secrets are refused.
    let reach_prefix = crate::runtime::state::reach::REACH_PREFIX;
    let reach = if bound
        .as_deref()
        .is_none_or(|id| id.starts_with(reach_prefix))
    {
        runtime_state
            .reach_for_peer(peer)
            .ok()
            .or_else(|| {
                access_job_token.and_then(|token| {
                    runtime_state
                        .reach_for_job_token(peer, token)
                        .ok()
                        .flatten()
                        .map(|(caller, _)| caller)
                })
            })
            .filter(|reach| bound.as_ref().is_none_or(|id| id == &reach.id))
    } else {
        None
    };
    if let Some(reach) = reach {
        let verdict = match frame {
            KernelIncomingFrame::Request {
                request: request @ crate::local::LocalDaemonRequest::RequestKernelAccess(_),
                kernel,
                ..
            } => match kernel {
                None => Err(Refusal::AlreadyGranted),
                Some(crate::local::KernelTarget::One(target)) => {
                    if router.kernel_access_covers_target(target).await {
                        Err(Refusal::AlreadyGranted)
                    } else {
                        runtime_state
                            .authorize_gateway_request(&reach.id, request)
                            .map_err(|error| Refusal::of(&error))
                    }
                }
                Some(crate::local::KernelTarget::Several(_)) => runtime_state
                    .authorize_gateway_request(&reach.id, request)
                    .map_err(|error| Refusal::of(&error)),
            },
            KernelIncomingFrame::Request {
                kernel: Some(_),
                request,
                ..
            } => runtime_state
                .authorize_gateway_request(&reach.id, request)
                .map_err(|error| Refusal::of(&error)),
            KernelIncomingFrame::Request { request, .. } => runtime_state
                .authorize_reach_request_policy(&reach.id, request)
                .map_err(|error| Refusal::of(&error)),
            KernelIncomingFrame::Subscribe {
                kernel: Some(_), ..
            }
            | KernelIncomingFrame::Unsubscribe { .. } => Ok(()),
            // Any of the owner's sessions (through an owner attachment), plus kernel-wide feeds.
            KernelIncomingFrame::Subscribe {
                session_id,
                attachment_id,
                subscription_scope,
                ..
            } => (matches!(
                kernel_subscription_scope(subscription_scope.as_deref()),
                KernelSubscriptionScope::RoomList | KernelSubscriptionScope::KernelResources
            ) || (runtime_state
                .attachment_owner_user_id(attachment_id)
                .await
                .is_ok_and(|owner| {
                    runtime_state.acts_for_owner(session_id, &reach.owner_user_id, &owner)
                })
                && runtime_state
                    .attachment_session_id(attachment_id)
                    .await
                    .is_ok_and(|attached| attached == *session_id)))
            .then_some(())
            .ok_or(Refusal::NotCovered),
        };
        if let Err(refusal) = verdict {
            deny_frame(
                runtime,
                outgoing_tx,
                close_tx,
                close_requested,
                frame,
                refusal,
                peer,
            );
            return Err(());
        }
        bound_grant
            .lock()
            .expect("bound grant poisoned")
            .get_or_insert_with(|| reach.id.clone());
        let mut caller = router
            .local_command_caller(
                KernelCommandSource::LocalIpc,
                KernelConnectionClass::KernelAgent,
            )
            .await;
        caller.caller_id = reach.id;
        caller.user_id = Some(reach.owner_user_id);
        return Ok(caller);
    }
    if bound
        .as_deref()
        .is_some_and(|id| id.starts_with("sudo:") || id.starts_with(reach_prefix))
    {
        deny_frame(
            runtime,
            outgoing_tx,
            close_tx,
            close_requested,
            frame,
            Refusal::Ended,
            peer,
        );
        return Err(());
    }
    // A grant request that names a kernel is a gateway request: the gateway
    // policy below refuses it, so it never raises a popup on this kernel.
    if let KernelIncomingFrame::Request {
        request_id,
        request: crate::local::LocalDaemonRequest::RequestKernelAccess(request),
        kernel: None,
        ..
    } = frame
    {
        let existing_grant = match runtime_state.access_grants_for(peer) {
            Ok(grants) => grants.into_iter().next(),
            Err(refusal) => {
                deny_frame(
                    runtime,
                    outgoing_tx,
                    close_tx,
                    close_requested,
                    frame,
                    refusal,
                    peer,
                );
                return Err(());
            }
        };
        let job_covered = if existing_grant.is_some() {
            false
        } else if let Some(token) = access_job_token {
            match runtime_state.access_grant_for_job_token(peer, token) {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(refusal) => {
                    deny_frame(
                        runtime,
                        outgoing_tx,
                        close_tx,
                        close_requested,
                        frame,
                        refusal,
                        peer,
                    );
                    return Err(());
                }
            }
        } else {
            false
        };
        let covered = existing_grant.is_some() || job_covered;
        if (bound.is_some() && !covered) || (covered && !request.reattach_only) {
            let refusal = if covered {
                Refusal::AlreadyGranted
            } else {
                runtime_state.access_end_for(peer).unwrap_or(Refusal::Ended)
            };
            deny_frame(
                runtime,
                outgoing_tx,
                close_tx,
                close_requested,
                frame,
                refusal,
                peer,
            );
            return Err(());
        }
        if let Some(grant) = existing_grant.filter(|_| request.reattach_only && !request.no_wait) {
            bound_grant
                .lock()
                .expect("bound grant poisoned")
                .get_or_insert_with(|| grant.summary.grant_id.clone());
            let _ = try_send_outgoing_frame(
                outgoing_tx,
                close_tx,
                close_requested,
                &runtime.transport_health,
                KernelOutgoingFrame::Response {
                    kernel: None,
                    request_id: request_id.clone(),
                    response: Box::new(Some(
                        serde_json::to_value(
                            crate::local::LocalDaemonResponse::KernelAccessGranted {
                                grant: grant.listed(),
                            },
                        )
                        .unwrap(),
                    )),
                    error: None,
                },
                None,
                None,
            );
            return Err(());
        }
        let router = Arc::clone(router);
        let runtime_state = runtime_state.clone();
        let request_id = request_id.clone();
        let request = request.clone();
        let peer = peer.clone();
        let outgoing_tx = outgoing_tx.clone();
        let close_tx = close_tx.clone();
        let close_requested = Arc::clone(close_requested);
        let health = runtime.transport_health.clone();
        let bound_grant = bound_grant.clone();
        let permit = match inbound_request_admission.try_acquire(
            connection_inbound_request_permits,
            &KernelCommandPriority::Normal,
        ) {
            Ok(permit) => permit,
            Err(error) => {
                health.record_inbound_overload_rejection();
                let _ = try_send_outgoing_frame(
                    &outgoing_tx,
                    &close_tx,
                    &close_requested,
                    &health,
                    KernelOutgoingFrame::Response {
                        kernel: None,
                        request_id,
                        response: Box::new(None),
                        error: Some(KernelTransportError {
                            code: "kernel_request_overloaded".into(),
                            message: format!("kernel request admission queue overloaded: {error}"),
                            retryable: true,
                        }),
                    },
                    None,
                    None,
                );
                return Err(());
            }
        };
        tokio::spawn(async move {
            let _permit = permit;
            let result = if request.no_wait {
                submit_without_waiting(&router, &runtime_state, &peer, &request).await
            } else {
                runtime_state
                    .request_kernel_access(peer.clone(), request)
                    .await
                    .map(|grant| {
                        // A socket never changes authority after its first admission.
                        // Existing subscriptions and queued deliveries retain that grant.
                        if runtime_state.access_grant_live(&grant.grant_id, &peer) {
                            bound_grant
                                .lock()
                                .expect("bound grant poisoned")
                                .get_or_insert_with(|| grant.grant_id.clone());
                        }
                        crate::local::LocalDaemonResponse::KernelAccessGranted { grant }
                    })
                    .map_err(|e| access_transport_error(&e))
            };
            let (response, error) = match result {
                Ok(response) => (Some(serde_json::to_value(response).unwrap()), None),
                Err(error) => (None, Some(error)),
            };
            let _ = try_send_outgoing_frame(
                &outgoing_tx,
                &close_tx,
                &close_requested,
                &health,
                KernelOutgoingFrame::Response {
                    kernel: None,
                    request_id,
                    response: Box::new(response),
                    error,
                },
                None,
                None,
            );
        });
        return Err(());
    }
    // Row 509: when a caller already covered by a live external grant asks for access to
    // this kernel or a gateway-reachable kernel, answer `kernel_access_already_granted`
    // directly without writing a human-only denial or raising a card.
    if let KernelIncomingFrame::Request {
        request: crate::local::LocalDaemonRequest::RequestKernelAccess(_),
        kernel: Some(crate::local::KernelTarget::One(target)),
        ..
    } = frame
    {
        let has_live_grant = runtime_state
            .access_grants_for(peer)
            .ok()
            .is_some_and(|grants| {
                grants.iter().any(|grant| {
                    bound
                        .as_ref()
                        .is_none_or(|id| id == &grant.summary.grant_id)
                })
            });
        if has_live_grant && router.kernel_access_covers_target(target).await {
            deny_frame(
                runtime,
                outgoing_tx,
                close_tx,
                close_requested,
                frame,
                Refusal::AlreadyGranted,
                peer,
            );
            return Err(());
        }
    }
    let (grant, verdict) = {
        let mut binding = bound_grant.lock().expect("bound grant poisoned");
        let candidates = runtime_state.access_grants_for(peer);
        let mut job_refusal = None;
        let grant = candidates
            .as_ref()
            .ok()
            .and_then(|candidates| {
                candidates
                    .iter()
                    .find(|grant| {
                        binding
                            .as_ref()
                            .is_none_or(|id| id == &grant.summary.grant_id)
                    })
                    .cloned()
            })
            .or_else(|| {
                let token = access_job_token?;
                match runtime_state.access_grant_for_job_token(peer, token) {
                    Ok(Some((grant, _)))
                        if binding
                            .as_ref()
                            .is_none_or(|id| id == &grant.summary.grant_id) =>
                    {
                        Some(grant)
                    }
                    Ok(_) => None,
                    Err(refusal) => {
                        job_refusal = Some(refusal);
                        None
                    }
                }
            });
        let verdict = match &grant {
            None if candidates.is_err() => Err(Refusal::Unconfirmed),
            None if job_refusal.is_some() => Err(job_refusal.unwrap()),
            // A socket stays bound to its first grant: once that is gone, so is access.
            None => match runtime_state.access_end_for(peer) {
                Some(ended) => Err(ended),
                None if binding.is_some() => Err(Refusal::Ended),
                None => Err(Refusal::NotCovered),
            },
            Some(grant) => match frame {
                // The target kernel owns the interaction and the session; the
                // origin checks the grant and the request shape only.
                KernelIncomingFrame::Request {
                    request,
                    kernel: Some(_),
                    ..
                } => runtime_state
                    .authorize_gateway_request(&grant.summary.grant_id, request)
                    .map_err(|error| Refusal::of(&error)),
                KernelIncomingFrame::Subscribe {
                    kernel: Some(_), ..
                } => Ok(()),
                KernelIncomingFrame::Request { request, .. } => runtime_state
                    .authorize_external_request(&grant.summary.grant_id, request)
                    .map_err(|error| Refusal::of(&error)),
                KernelIncomingFrame::Subscribe {
                    session_id,
                    attachment_id,
                    subscription_scope,
                    ..
                } => (matches!(
                    kernel_subscription_scope(subscription_scope.as_deref()),
                    KernelSubscriptionScope::RoomList | KernelSubscriptionScope::KernelResources
                ) || router
                    .session_id_for_attachment_access(attachment_id)
                    .as_deref()
                    == Some(session_id.as_str()))
                .then_some(())
                .ok_or(Refusal::NotCovered),
                KernelIncomingFrame::Unsubscribe { .. } => Ok(()),
            },
        };
        if let (Some(grant), Ok(())) = (&grant, &verdict) {
            binding.get_or_insert_with(|| grant.summary.grant_id.clone());
        }
        (grant, verdict)
    };
    // A same-machine owner/root diagnostic shell may read local GetDaemonHealth without
    // requesting a grant, and on an unlinked kernel (no configured relay / Cloud owner yet)
    // may also complete initial local Cloud enrollment without blocking on an ownerless
    // access request. Unapproved provider agents, sandboxes, kernel-launched children,
    // revoked holders, remote kernels, and all other requests stay refused.
    let local_owner_caller_prefix = match (&verdict, frame) {
        (
            Err(Refusal::NotCovered),
            KernelIncomingFrame::Request {
                request: crate::local::LocalDaemonRequest::GetDaemonHealth(_),
                kernel: None,
                ..
            },
        ) => Some("local-owner-health"),
        (
            Err(Refusal::NotCovered),
            KernelIncomingFrame::Request {
                request,
                kernel: None,
                ..
            },
        ) if router.allows_local_owner_unlinked_cloud_request(request) => {
            Some("local-owner-cloud-bootstrap")
        }
        _ => None,
    };
    if let Some(caller_prefix) = local_owner_caller_prefix {
        match runtime_state.is_local_owner_diagnostic_peer(peer) {
            Ok(true) => {
                let mut caller = router
                    .local_command_caller(
                        KernelCommandSource::LocalIpc,
                        KernelConnectionClass::Unauthenticated,
                    )
                    .await;
                caller.caller_id = format!("{caller_prefix}:{}", peer.pid);
                caller.user_id = None;
                return Ok(caller);
            }
            Ok(false) => {}
            Err(refusal) => {
                deny_frame(
                    runtime,
                    outgoing_tx,
                    close_tx,
                    close_requested,
                    frame,
                    refusal,
                    peer,
                );
                return Err(());
            }
        }
    }
    if let Err(refusal) = verdict {
        deny_frame(
            runtime,
            outgoing_tx,
            close_tx,
            close_requested,
            frame,
            refusal,
            peer,
        );
        return Err(());
    }
    let grant = grant.expect("allowed grant");
    let mut caller = router
        .local_command_caller(
            KernelCommandSource::LocalIpc,
            KernelConnectionClass::ExternalAgent,
        )
        .await;
    caller.caller_id = grant.summary.grant_id;
    caller.user_id = Some(grant.summary.owner_user_id);
    Ok(caller)
}

pub(crate) fn access_transport_error(
    error: &crate::error::DaemonError,
) -> crate::transport::kernel_protocol::KernelTransportError {
    match Refusal::exact(error) {
        Some(refusal) => {
            let mut transport = refusal.transport_error();
            if refusal == Refusal::Unconfirmed {
                transport.retryable = false;
            }
            transport
        }
        None => map_kernel_error(error),
    }
}

/// `--no-wait`: the kernel records the request, raises the popup and answers at once. The
/// owner's decision binds to the holder, so the requester may exit (and a sandbox may tear
/// down its namespace) before it; status reports the outcome by holder identity.
async fn submit_without_waiting(
    router: &CommandRouter,
    runtime_state: &crate::runtime::state::KernelRuntimeState,
    peer: &ProcessIdentity,
    request: &crate::local::RequestKernelAccessRequest,
) -> Result<
    crate::local::LocalDaemonResponse,
    crate::transport::kernel_protocol::KernelTransportError,
> {
    use crate::local::KernelAccessHolderState;
    use crate::runtime::state::AccessSubmission;
    let status_response = |mut status: crate::local::KernelAccessStatus| async move {
        router
            .populate_kernel_access_covered_kernels(&mut status)
            .await;
        crate::local::LocalDaemonResponse::KernelAccessStatus { status }
    };
    // Asking again while the owner decides is the same request.
    let current = runtime_state
        .kernel_access_status(peer, request.holder_pid)
        .map_err(|e| access_transport_error(&e))?;
    if current.state == KernelAccessHolderState::Granted
        || (!request.reattach_only && current.state == KernelAccessHolderState::Pending)
    {
        return Ok(status_response(current).await);
    }
    match runtime_state
        .submit_kernel_access(peer, request)
        .map_err(|e| access_transport_error(&e))?
    {
        AccessSubmission::Granted(_) => {
            let status = runtime_state
                .kernel_access_status(peer, request.holder_pid)
                .map_err(|e| access_transport_error(&e))?;
            Ok(status_response(status).await)
        }
        AccessSubmission::Pending(pending) => {
            let opened = runtime_state
                .open_kernel_access_decision(&pending)
                .await
                .map_err(|e| access_transport_error(&e))?;
            let answer = runtime_state
                .kernel_access_status(peer, request.holder_pid)
                .map(|status| crate::local::LocalDaemonResponse::KernelAccessStatus { status })
                .map_err(|e| access_transport_error(&e));
            let runtime_state = runtime_state.clone();
            tokio::spawn(async move {
                // Denial, expiry, and holder exit are audited and recorded in
                // request_outcome inside complete_kernel_access_decision.
                let _ = runtime_state
                    .complete_kernel_access_decision(pending, None, opened)
                    .await;
            });
            answer
        }
    }
}

fn deny_frame(
    runtime: &KernelTransportRuntime,
    outgoing_tx: &KernelOutgoingSender,
    close_tx: &mpsc::UnboundedSender<ConnectionCloseCommand>,
    close_requested: &Arc<AtomicBool>,
    frame: &KernelIncomingFrame,
    refusal: Refusal,
    peer: &ProcessIdentity,
) {
    let request_id = match frame {
        KernelIncomingFrame::Request { request_id, .. }
        | KernelIncomingFrame::Subscribe { request_id, .. }
        | KernelIncomingFrame::Unsubscribe { request_id } => request_id.clone(),
    };
    let mut error = refusal.transport_error_for(peer.pid);
    if refusal == Refusal::Unconfirmed {
        error.retryable = false;
    }
    let _ = try_send_outgoing_frame(
        outgoing_tx,
        close_tx,
        close_requested,
        &runtime.transport_health,
        KernelOutgoingFrame::Response {
            kernel: None,
            request_id,
            response: Box::new(None),
            error: Some(error),
        },
        None,
        None,
    );
}

fn is_job_token_only(
    runtime_state: &crate::runtime::state::KernelRuntimeState,
    peer: &ProcessIdentity,
    access_job_token: Option<&str>,
) -> bool {
    let Some(token) = access_job_token else {
        return false;
    };
    let os_covered = runtime_state
        .access_grants_for(peer)
        .is_ok_and(|grants| !grants.is_empty())
        || runtime_state.reach_for_peer(peer).is_ok();
    if os_covered {
        return false;
    }
    runtime_state
        .access_grant_for_job_token(peer, token)
        .is_ok_and(|found| found.is_some())
        || runtime_state
            .reach_for_job_token(peer, token)
            .is_ok_and(|found| found.is_some())
}

pub(super) fn delivery_live(
    runtime: &crate::runtime::state::KernelRuntimeState,
    peer: Option<&crate::runtime::kernel_access::process::ProcessIdentity>,
    access_job_token: Option<&str>,
    bound: &std::sync::Mutex<Option<String>>,
) -> bool {
    peer.is_none_or(|peer| {
        !peer.gone()
            && bound
                .lock()
                .expect("bound grant poisoned")
                .as_deref()
                .is_none_or(|id| {
                    if id.starts_with("sudo:") {
                        runtime.sudo_peer_live(id, peer)
                    } else if id.starts_with(crate::runtime::state::reach::REACH_PREFIX) {
                        runtime.reach_peer_live_with_job(id, peer, access_job_token)
                    } else {
                        runtime.access_grant_live_with_job(id, peer, access_job_token)
                    }
                })
    })
}

const SEPARATE_PID_NAMESPACE_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const SEPARATE_PID_NAMESPACE_MAX_LIFETIME: Duration = Duration::from_secs(30);
const SEPARATE_PID_NAMESPACE_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SEPARATE_PID_NAMESPACE_MESSAGE: &str = "Local kernel access cannot verify a client running in a separate Linux PID namespace \
     (SO_PEERCRED returned pid 0). Run the kernel and client in the same PID namespace \
     (for example as a host service or systemd unit), or connect via the authenticated kernel endpoint.";

fn separate_pid_namespace_error() -> KernelTransportError {
    KernelTransportError {
        code: Refusal::LocalOnly.code().into(),
        message: SEPARATE_PID_NAMESPACE_MESSAGE.into(),
        retryable: false,
    }
}

#[allow(
    clippy::result_large_err,
    reason = "tokio-tungstenite accept_hdr_async callback requires ErrorResponse"
)]
async fn accept_unix_websocket(
    stream: tokio::net::UnixStream,
) -> Option<(
    tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>,
    Option<zeroize::Zeroizing<String>>,
)> {
    let mut access_job_token = None;
    let socket = tokio::time::timeout(
        super::WEBSOCKET_HANDSHAKE_TIMEOUT,
        accept_hdr_async(
            stream,
            |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                if request.headers().contains_key("origin")
                    || request.headers().contains_key("authorization")
                {
                    let mut error =
                        ErrorResponse::new(Some("Unix access uses OS identity only".into()));
                    *error.status_mut() = StatusCode::FORBIDDEN;
                    return Err(error);
                }
                let mut job_headers = request.headers().get_all(ACCESS_JOB_HEADER).iter();
                if let Some(first) = job_headers.next() {
                    if job_headers.next().is_some() {
                        let mut error =
                            ErrorResponse::new(Some("Duplicate access job header".into()));
                        *error.status_mut() = StatusCode::FORBIDDEN;
                        return Err(error);
                    }
                    let Ok(raw) = first.to_str() else {
                        let mut error =
                            ErrorResponse::new(Some("Invalid access job header".into()));
                        *error.status_mut() = StatusCode::FORBIDDEN;
                        return Err(error);
                    };
                    let trimmed = raw.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > MAX_ACCESS_JOB_HEADER_BYTES
                        || trimmed
                            .chars()
                            .any(|ch| ch.is_control() || ch.is_whitespace())
                    {
                        let mut error =
                            ErrorResponse::new(Some("Invalid access job header".into()));
                        *error.status_mut() = StatusCode::FORBIDDEN;
                        return Err(error);
                    }
                    access_job_token = Some(zeroize::Zeroizing::new(trimmed.to_owned()));
                }
                Ok(response)
            },
        ),
    )
    .await
    .ok()
    .and_then(Result::ok)?;
    Some((socket, access_job_token))
}

// The refusal path for a peer in a separate Linux PID namespace: only Linux reports one.
#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SeparateNamespaceIncomingFrame {
    Request { request_id: String },
    Subscribe { request_id: String },
    Unsubscribe { request_id: String },
}

/// Fail-closed refusal loop for a same-UID Linux peer in a separate PID namespace.
/// Never receives `router`, `runtime`, or admission state, so no command, grant,
/// subscription, or sudo path can ever be entered.
async fn serve_separate_pid_namespace_socket(
    mut socket: tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>,
) {
    let deadline = tokio::time::Instant::now() + SEPARATE_PID_NAMESPACE_MAX_LIFETIME;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let wait = remaining.min(SEPARATE_PID_NAMESPACE_IDLE_TIMEOUT);
        let message = match tokio::time::timeout(wait, socket.next()).await {
            Ok(Some(Ok(message))) => message,
            Ok(Some(Err(_))) | Ok(None) | Err(_) => break,
        };
        let payload = match message {
            Message::Text(text) => text.as_bytes().to_vec(),
            Message::Binary(bytes) => bytes.to_vec(),
            Message::Ping(payload) => {
                let pong_result = tokio::time::timeout(
                    SEPARATE_PID_NAMESPACE_WRITE_TIMEOUT,
                    socket.send(Message::Pong(payload)),
                )
                .await;
                if !matches!(pong_result, Ok(Ok(()))) {
                    break;
                }
                continue;
            }
            Message::Pong(_) | Message::Frame(_) => continue,
            Message::Close(_) => break,
        };
        let Ok(frame) = serde_json::from_slice::<SeparateNamespaceIncomingFrame>(&payload) else {
            break;
        };
        let request_id = match frame {
            SeparateNamespaceIncomingFrame::Request { request_id }
            | SeparateNamespaceIncomingFrame::Subscribe { request_id }
            | SeparateNamespaceIncomingFrame::Unsubscribe { request_id } => request_id,
        };
        let reply = KernelOutgoingFrame::Response {
            kernel: None,
            request_id,
            response: Box::new(None),
            error: Some(separate_pid_namespace_error()),
        };
        let Ok(serialized) = serialize_frame(&reply) else {
            break;
        };
        let send_result = tokio::time::timeout(
            SEPARATE_PID_NAMESPACE_WRITE_TIMEOUT,
            socket.send(Message::Text(serialized.into())),
        )
        .await;
        if !matches!(send_result, Ok(Ok(()))) {
            break;
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
}

pub(super) async fn serve_connection(
    runtime: Arc<KernelTransportRuntime>,
    router: Arc<CommandRouter>,
    admission: InboundRequestAdmission,
    stream: tokio::net::UnixStream,
) {
    let peer = crate::runtime::kernel_access::process::peer(&stream);
    serve_connection_with_peer(runtime, router, admission, stream, peer).await;
}

async fn serve_connection_with_peer(
    runtime: Arc<KernelTransportRuntime>,
    router: Arc<CommandRouter>,
    admission: InboundRequestAdmission,
    stream: tokio::net::UnixStream,
    peer: Result<ProcessIdentity, crate::runtime::kernel_access::process::PeerIdentityError>,
) {
    match peer {
        Ok(peer) => {
            if let Some((socket, access_job_token)) = accept_unix_websocket(stream).await {
                let _ = serve_kernel_socket(
                    runtime,
                    router,
                    admission,
                    socket,
                    KernelConnectionClass::Unauthenticated,
                    Some(peer),
                    access_job_token,
                    None,
                    true,
                )
                .await;
            }
        }
        Err(crate::runtime::kernel_access::process::PeerIdentityError::SeparatePidNamespace) => {
            crate::logging::warn_with_fields(
                "daemon.unix_access",
                "refusing local Unix client from a separate Linux PID namespace",
                serde_json::json!({
                    "reason": "separate_pid_namespace",
                }),
            );
            if let Some((socket, _)) = accept_unix_websocket(stream).await {
                serve_separate_pid_namespace_socket(socket).await;
            }
        }
        Err(
            crate::runtime::kernel_access::process::PeerIdentityError::DifferentUser
            | crate::runtime::kernel_access::process::PeerIdentityError::Unavailable,
        ) => {}
    }
}

/// Stable across reconnects, separate CLI subprocesses under the same grant, and
/// kernel restarts (when the grant survives restart), while separate for each OS
/// user and each admitted grant/authority.
pub(super) fn command_cache_id(peer: &ProcessIdentity, command: &KernelCommand) -> String {
    serde_json::json!([
        "unix-grant-command",
        peer.uid,
        command.caller.caller_id,
        command.command_id,
    ])
    .to_string()
}

/// What a grant holder asks of the kernel gateway.
pub(super) enum GatewayRoute {
    List,
    Forward {
        target: crate::local::KernelTarget,
        request: Box<crate::local::LocalDaemonRequest>,
    },
}

const SUBSCRIPTION_SILENCE: std::time::Duration = std::time::Duration::from_secs(30);

/// Serves an admitted subscription on another kernel: the target's events are
/// relayed to this connection until the agent unsubscribes or the kernel stops
/// answering, which the agent is told with the subscribe request's own id.
pub(super) async fn serve_gateway_subscription(
    connection: &IncomingConnection<'_>,
    request_id: String,
    kernel: String,
    request: crate::runtime::kernel_gateway::SubscribeRequest,
) {
    let IncomingConnection {
        runtime,
        router,
        connection_state,
        outgoing_tx,
        close_tx,
        close_requested,
        ..
    } = *connection;
    let gateway = Arc::clone(router.kernel_gateway());
    let health = runtime.transport_health.clone();
    let (outgoing_tx, close_tx, close_requested) = (
        outgoing_tx.clone(),
        close_tx.clone(),
        Arc::clone(close_requested),
    );
    let origin = crate::runtime::kernel_gateway::Origin {
        grant_id: request.grant_id.clone(),
        harness: "watch".into(),
    };
    let task = tokio::spawn(async move {
        let send = |frame| {
            try_send_outgoing_frame(
                &outgoing_tx,
                &close_tx,
                &close_requested,
                &health,
                frame,
                None,
                None,
            )
        };
        let subscription = match gateway.subscribe(&kernel, request).await {
            Ok(subscription) => subscription,
            Err(failure) => {
                send(KernelOutgoingFrame::Response {
                    kernel: Some(kernel),
                    request_id,
                    response: Box::new(None),
                    error: Some(failure.transport_error()),
                });
                return;
            }
        };
        let crate::runtime::kernel_gateway::ForwardedSubscription {
            ack, mut events, ..
        } = subscription;
        if !send(KernelOutgoingFrame::Response {
            kernel: Some(kernel.clone()),
            request_id: request_id.clone(),
            response: Box::new(Some(ack)),
            error: None,
        }) {
            return;
        }
        let mut last_event_id = None;
        // The kernel sends a heartbeat every 5 s; silence for six of them means it is gone
        // (the relay does not say so when a target dies with a subscription open).
        let mut quiet_since = tokio::time::Instant::now();
        let probed_kernel = kernel.clone();
        let unaccepted = gateway.until_unaccepted(&probed_kernel, &origin);
        tokio::pin!(unaccepted);
        loop {
            let (event_id, body) = tokio::select! {
                next = events.recv() => match next {
                    Some(event) => event,
                    None => break,
                },
                _ = tokio::time::sleep_until(quiet_since + SUBSCRIPTION_SILENCE) => break,
                error = &mut unaccepted => {
                    send(KernelOutgoingFrame::Response {
                        kernel: Some(kernel),
                        request_id,
                        response: Box::new(None),
                        error: Some(error.transport_error()),
                    });
                    return;
                }
            };
            quiet_since = tokio::time::Instant::now();
            let Ok(event) = serde_json::from_slice::<KernelEvent>(&body) else {
                continue;
            };
            last_event_id = Some(event_id);
            // An event an external peer may not see is skipped, not offered to the writer:
            // a denied frame stops it for good.
            if !super::outbound::is_public_event(&event) {
                continue;
            }
            if !send(KernelOutgoingFrame::Event {
                event_id,
                kernel: Some(kernel.clone()),
                // The other kernel takes this gateway for a terminal of the owner.
                event: Box::new(event.for_agent()),
            }) {
                return;
            }
        }
        // A cut link is also how a revoked gateway finds out: say so instead of "resubscribe".
        let revoked = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            gateway.revoked_after_loss(&kernel),
        )
        .await
        .ok()
        .flatten();
        let ended = revoked.unwrap_or_else(|| {
            crate::runtime::kernel_gateway::GatewayError::SubscriptionEnded {
                name: kernel.clone(),
                last_event_id,
            }
        });
        send(KernelOutgoingFrame::Response {
            kernel: Some(kernel),
            request_id,
            response: Box::new(None),
            error: Some(ended.transport_error()),
        });
    });
    let mut state = connection_state.lock().await;
    if let Some(previous) = state.watch_task.replace(task) {
        previous.abort();
    }
}

/// Serves an admitted gateway request and answers on the same connection. The
/// permit bounds concurrent gateway requests like any other request.
pub(super) fn serve_gateway(
    connection: &IncomingConnection<'_>,
    caller: &KernelCaller,
    request_id: String,
    command_id: Option<String>,
    route: GatewayRoute,
) {
    let IncomingConnection {
        runtime,
        router,
        inbound_request_admission,
        connection_inbound_request_permits,
        outgoing_tx,
        close_tx,
        close_requested,
        ..
    } = *connection;
    let permit = match inbound_request_admission.try_acquire(
        connection_inbound_request_permits,
        &KernelCommandPriority::Normal,
    ) {
        Ok(permit) => permit,
        Err(error) => {
            runtime.transport_health.record_inbound_overload_rejection();
            let _ = try_send_outgoing_frame(
                outgoing_tx,
                close_tx,
                close_requested,
                &runtime.transport_health,
                KernelOutgoingFrame::Response {
                    kernel: None,
                    request_id,
                    response: Box::new(None),
                    error: Some(KernelTransportError {
                        code: "kernel_request_overloaded".into(),
                        message: format!("kernel request admission queue overloaded: {error}"),
                        retryable: true,
                    }),
                },
                None,
                None,
            );
            return;
        }
    };
    let grant_id = caller.caller_id.clone();
    let harness = router
        .runtime_state()
        .gateway_origin(&grant_id)
        .map(|origin| origin.harness)
        .unwrap_or_else(|| "unknown".into());
    let router = Arc::clone(router);
    let health = runtime.transport_health.clone();
    let (outgoing_tx, close_tx, close_requested) = (
        outgoing_tx.clone(),
        close_tx.clone(),
        Arc::clone(close_requested),
    );
    tokio::spawn(async move {
        let _permit = permit;
        let command_id = command_id.unwrap_or_else(|| request_id.clone());
        let origin = crate::runtime::kernel_gateway::Origin { grant_id, harness };
        let echoed = match &route {
            GatewayRoute::Forward {
                target: crate::local::KernelTarget::One(kernel),
                ..
            } => Some(kernel.clone()),
            GatewayRoute::Forward {
                target: crate::local::KernelTarget::Several(_),
                ..
            }
            | GatewayRoute::List => None,
        };
        let outcome = match route {
            GatewayRoute::Forward {
                target: crate::local::KernelTarget::One(kernel),
                request,
            } => {
                crate::runtime::kernel_gateway::forward_audited(
                    &router,
                    &origin,
                    &origin,
                    &command_id,
                    &kernel,
                    &request,
                )
                .await
            }
            // The kernel a grant holder asks is not in the gateway's list and answers a
            // request without `kernel`, so the entries are the other kernels.
            GatewayRoute::Forward {
                target: crate::local::KernelTarget::Several(several),
                request,
            } => crate::runtime::kernel_gateway::FanOut {
                router: &router,
                origin: &origin,
                follow_origin: &origin,
                command_id: &command_id,
                request: &request,
            }
            .run(&several, None)
            .await
            .map(|results| {
                serde_json::to_value(crate::local::LocalDaemonResponse::GatewayFanOut { results })
                    .expect("fan-out answer serializes")
            }),
            GatewayRoute::List => router.kernel_gateway().kernels().await.map(|kernels| {
                serde_json::to_value(crate::local::LocalDaemonResponse::GatewayKernelsListed {
                    kernels,
                })
                .expect("kernel list serializes")
            }),
        };
        let (response, error) = match outcome {
            Ok(value) => (Some(value), None),
            Err(failure) => (None, Some(failure.transport_error())),
        };
        let _ = try_send_outgoing_frame(
            &outgoing_tx,
            &close_tx,
            &close_requested,
            &health,
            KernelOutgoingFrame::Response {
                kernel: echoed,
                request_id,
                response: Box::new(response),
                error,
            },
            None,
            None,
        );
    });
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::kernel_access::process::PeerIdentityError;
    use tokio_tungstenite::{
        client_async,
        tungstenite::{
            client::IntoClientRequest,
            http::{
                header::{AUTHORIZATION, ORIGIN},
                HeaderValue,
            },
            Error as WebSocketError,
        },
    };

    fn test_transport_parts() -> (
        Arc<KernelTransportRuntime>,
        Arc<CommandRouter>,
        InboundRequestAdmission,
    ) {
        let app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ));
        let runtime = Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
        let admission = InboundRequestAdmission::new(CONNECTION_INBOUND_REQUEST_LIMIT);
        (runtime, router, admission)
    }

    async fn read_json_response(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>,
    ) -> Value {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match socket
                    .next()
                    .await
                    .expect("stream open")
                    .expect("valid websocket frame")
                {
                    Message::Text(text) => {
                        break serde_json::from_str(&text).expect("valid JSON frame");
                    }
                    Message::Ping(_) | Message::Pong(_) => continue,
                    other => panic!("expected text response frame, got {other:?}"),
                }
            }
        })
        .await
        .expect("response before timeout")
    }

    #[tokio::test]
    async fn separate_pid_namespace_refuses_requests_and_subscriptions_with_clear_error() {
        let (runtime, router, admission) = test_transport_parts();
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection_with_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission,
            server,
            Err(PeerIdentityError::SeparatePidNamespace),
        ));

        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake should not hang")
        .expect(
            "separate PID namespace peer should complete websocket handshake to receive refusal",
        );

        let frames = [
            (
                "req-status",
                serde_json::json!({
                    "type": "request",
                    "request_id": "req-status",
                    "request": { "GetKernelAccessStatus": {} }
                }),
            ),
            (
                "req-gateway",
                serde_json::json!({
                    "type": "request",
                    "request_id": "req-gateway",
                    "request": { "ListGatewayKernels": {} }
                }),
            ),
            (
                "req-access",
                serde_json::json!({
                    "type": "request",
                    "request_id": "req-access",
                    "request": { "RequestKernelAccess": { "no_wait": true } }
                }),
            ),
            (
                "req-sub",
                serde_json::json!({
                    "type": "subscribe",
                    "request_id": "req-sub",
                    "session_id": "any-session",
                    "attachment_id": "any-attachment"
                }),
            ),
        ];

        for (expected_id, frame) in frames {
            assert!(
                serde_json::from_value::<KernelIncomingFrame>(frame.clone()).is_ok(),
                "test fixture must be a valid KernelIncomingFrame: {frame}"
            );
            socket
                .send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
            let reply = read_json_response(&mut socket).await;
            assert_eq!(reply["type"], "response", "{reply}");
            assert_eq!(reply["request_id"], expected_id, "{reply}");
            assert!(reply["response"].is_null(), "{reply}");
            assert_eq!(
                reply["error"]["code"], "kernel_access_local_only",
                "{reply}"
            );
            assert_eq!(reply["error"]["retryable"], false, "{reply}");
            let message = reply["error"]["message"]
                .as_str()
                .expect("refusal message string");
            assert!(
                message.contains("PID namespace") && message.contains("pid 0"),
                "expected clear PID namespace explanation, got: {message}"
            );
            assert!(
                message.contains("same PID namespace")
                    && message.contains("authenticated kernel endpoint"),
                "expected actionable next step, got: {message}"
            );
        }

        // Verify nothing was admitted to the router or transport health.
        assert_eq!(
            router
                .transport_health_store()
                .snapshot(
                    RECENT_EVENT_LIMIT,
                    COMMAND_RESULT_CACHE_LIMIT,
                    CONNECTION_INBOUND_REQUEST_LIMIT,
                )
                .active_subscriptions,
            0
        );

        let _ = socket.close(None).await;
        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task should exit promptly after close")
            .unwrap();
    }

    #[tokio::test]
    async fn separate_pid_namespace_still_rejects_origin_and_authorization_headers() {
        for (header, value) in [
            (ORIGIN, "http://evil.example"),
            (AUTHORIZATION, "Bearer fake-token"),
        ] {
            let (runtime, router, admission) = test_transport_parts();
            let (client, server) = tokio::net::UnixStream::pair().unwrap();
            let server_task = tokio::spawn(serve_connection_with_peer(
                runtime,
                router,
                admission,
                server,
                Err(PeerIdentityError::SeparatePidNamespace),
            ));

            let mut request = "ws://localhost/".into_client_request().unwrap();
            request
                .headers_mut()
                .insert(header.clone(), HeaderValue::from_static(value));
            let err = tokio::time::timeout(Duration::from_secs(5), client_async(request, client))
                .await
                .expect("handshake should not hang")
                .expect_err("Origin/Authorization headers must be rejected with 403");
            match err {
                WebSocketError::Http(response) => {
                    assert_eq!(response.status(), StatusCode::FORBIDDEN);
                }
                other => panic!("expected HTTP 403 rejection for {header}, got {other:?}"),
            }

            tokio::time::timeout(Duration::from_secs(5), server_task)
                .await
                .expect("server task should exit after 403")
                .unwrap();
        }
    }

    #[tokio::test]
    async fn different_user_and_unavailable_drop_without_websocket_handshake() {
        for peer_error in [
            PeerIdentityError::DifferentUser,
            PeerIdentityError::Unavailable,
        ] {
            let (runtime, router, admission) = test_transport_parts();
            let (client, server) = tokio::net::UnixStream::pair().unwrap();
            let server_task = tokio::spawn(serve_connection_with_peer(
                runtime,
                router,
                admission,
                server,
                Err(peer_error),
            ));

            let err = tokio::time::timeout(
                Duration::from_secs(5),
                client_async("ws://localhost/", client),
            )
            .await
            .expect("dropped socket should fail promptly")
            .expect_err("different-user or unavailable peer must not complete WS handshake");
            assert!(
                !matches!(err, WebSocketError::Http(_)),
                "different-user or unavailable peer must drop silently without HTTP response, got {err:?}"
            );

            tokio::time::timeout(Duration::from_secs(5), server_task)
                .await
                .expect("server task should finish immediately")
                .unwrap();
        }
    }

    #[tokio::test]
    async fn separate_pid_namespace_closes_cleanly_on_bad_frame() {
        let (runtime, router, admission) = test_transport_parts();
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection_with_peer(
            runtime,
            router,
            admission,
            server,
            Err(PeerIdentityError::SeparatePidNamespace),
        ));

        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake should not hang")
        .expect("handshake should succeed");

        socket
            .send(Message::Text("not valid json".into()))
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task should close cleanly on bad frame")
            .unwrap();
    }

    #[tokio::test]
    async fn same_namespace_unix_peer_completes_handshake_and_answers_status() {
        let (runtime, router, admission) = test_transport_parts();
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection(runtime, router, admission, server));

        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake should not hang")
        .expect("same-namespace same-UID peer should complete websocket handshake");

        let request = serde_json::json!({
            "type": "request",
            "request_id": "req-same-ns",
            "request": { "ListSessions": null }
        });
        socket
            .send(Message::Text(request.to_string().into()))
            .await
            .unwrap();
        let reply = read_json_response(&mut socket).await;
        assert_eq!(reply["type"], "response", "{reply}");
        assert_eq!(reply["request_id"], "req-same-ns", "{reply}");
        assert_eq!(
            reply["error"]["code"], "kernel_access_not_covered",
            "same-namespace peer should reach normal admission, got: {reply}"
        );
        let message = reply["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains(&format!(
                "chariox access cover --pid {}",
                std::process::id()
            )),
            "normal admission should identify this process's real PID, got: {message}"
        );

        let _ = socket.close(None).await;
        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task should exit promptly after close")
            .unwrap();
    }

    fn hosted_test_app_with_gateway_inventory() -> (DaemonApp, String) {
        let mut config = crate::DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("laptop".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.invalid".into(),
            email: "owner@example.test".into(),
            account_id: "acct-1".into(),
            user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            account_slug: "owner".into(),
            realm_id: "realm-1".into(),
            relay_url: "wss://relay.invalid".into(),
            issuer_id: "issuer-1".into(),
            client_id: Some("client-1".into()),
            client_alias: None,
            machine_id: Some(config.host_machine_id.clone()),
            machine_credential: None,
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: None,
            ..Default::default()
        });
        let own_daemon_id = config.daemon_id.clone();
        let own_machine_id = config.host_machine_id.clone();
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        let inventory = app.remote_relay_inventory_projection_store();
        inventory.update(
            crate::local::RemoteMachineInventory::default(),
            vec![
                // Duplicate entry for this kernel itself: must not appear twice in `kernels`.
                chariox_relay::protocol::RelayKernelPresence {
                    kernel_id: own_daemon_id.clone(),
                    machine_id: own_machine_id,
                    machine_alias: Some("laptop".into()),
                    relay_alias: Some("laptop".into()),
                    kernel_alias: None,
                    available_providers: vec![],
                    provider_accounts: vec![],
                    capabilities: vec!["kernel_gateway_v1".into()],
                    accepting_remote_leases: false,
                    leased_agent_count: 0,
                    local_session_count: 0,
                    public_key: "own-key".into(),
                    local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
                    kernel_started_at_ms: None,
                },
                chariox_relay::protocol::RelayKernelPresence {
                    kernel_id: "k-rent".into(),
                    machine_id: "m-rent".into(),
                    machine_alias: Some("gpu-machine".into()),
                    relay_alias: Some("gpu-box".into()),
                    kernel_alias: None,
                    available_providers: vec![],
                    provider_accounts: vec![],
                    capabilities: vec!["kernel_gateway_v1".into()],
                    accepting_remote_leases: true,
                    leased_agent_count: 0,
                    local_session_count: 0,
                    public_key: "rent-key".into(),
                    local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
                    kernel_started_at_ms: None,
                },
            ],
        );
        inventory.pin_fresh_for_tests();
        (app, own_daemon_id)
    }

    fn transport_parts_from_app(
        app: DaemonApp,
    ) -> (
        Arc<KernelTransportRuntime>,
        Arc<CommandRouter>,
        InboundRequestAdmission,
    ) {
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ));
        let runtime = Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
        let admission = InboundRequestAdmission::new(CONNECTION_INBOUND_REQUEST_LIMIT);
        (runtime, router, admission)
    }

    async fn send_and_read(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>,
        frame: Value,
    ) -> Value {
        socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .unwrap();
        read_json_response(socket).await
    }

    #[tokio::test]
    async fn granted_status_and_request_cover_local_and_hosted_gateway_kernels_without_leaking_to_uncovered(
    ) {
        let (app, own_daemon_id) = hosted_test_app_with_gateway_inventory();
        let (runtime, router, admission) = transport_parts_from_app(app);
        // Use the test harness parent PID as the external OS peer so it is not the kernel
        // process itself (`access_requester` refuses the kernel's own process tree).
        let external_peer =
            crate::runtime::kernel_access::process::inspect(unsafe { libc::getppid() as u32 })
                .unwrap()
                .0;
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection_with_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission,
            server,
            Ok(external_peer.clone()),
        ));
        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake should not hang")
        .expect("unix websocket handshake");

        // 1. Uncovered caller gets `not_requested` and zero kernel inventory.
        let uncovered = send_and_read(
            &mut socket,
            serde_json::json!({
                "type": "request",
                "request_id": "status-uncovered",
                "request": { "GetKernelAccessStatus": { "holder_pid": external_peer.pid } }
            }),
        )
        .await;
        assert_eq!(
            uncovered["response"]["KernelAccessStatus"]["status"]["state"], "not_requested",
            "{uncovered}"
        );
        assert!(
            uncovered["response"]["KernelAccessStatus"]["status"]
                .get("kernels")
                .is_none(),
            "uncovered caller must not see covered kernels: {uncovered}"
        );

        // 2. Admit a live external grant for the external peer.
        let state = router.runtime_state();
        state.admit_test_grant("grant-509", external_peer.clone());

        let granted = send_and_read(
            &mut socket,
            serde_json::json!({
                "type": "request",
                "request_id": "status-granted",
                "request": { "GetKernelAccessStatus": { "holder_pid": external_peer.pid } }
            }),
        )
        .await;
        let status = &granted["response"]["KernelAccessStatus"]["status"];
        assert_eq!(status["state"], "granted", "{granted}");
        let kernels = status["kernels"]
            .as_array()
            .expect("granted status includes covered kernels");
        assert_eq!(
            kernels.len(),
            2,
            "local kernel must not be duplicated: {kernels:?}"
        );
        assert_eq!(kernels[0]["kernel_id"], own_daemon_id);
        assert_eq!(kernels[0]["name"], "laptop");
        assert_eq!(
            kernels[0]["reason"],
            "local kernel covered by active access grant"
        );
        assert!(kernels[0].get("via").is_none());
        assert_eq!(kernels[0]["status"], "online");

        assert_eq!(kernels[1]["kernel_id"], "k-rent");
        assert_eq!(kernels[1]["name"], "gpu-box");
        assert_eq!(
            kernels[1]["reason"],
            "owner's kernel covered by active access grant (no new approval needed)"
        );
        assert_eq!(kernels[1]["via"], "hosted");
        assert_eq!(kernels[1]["status"], "online");

        // 3. RequestKernelAccess on local or any covered gateway kernel returns
        //    `kernel_access_already_granted` and raises zero cards.
        for (req_id, target) in [
            ("req-none", None),
            ("req-own-id", Some(own_daemon_id.as_str())),
            ("req-own-name", Some("laptop")),
            ("req-rent-id", Some("k-rent")),
            ("req-rent-name", Some("gpu-box")),
            ("req-rent-machine", Some("gpu-machine")),
        ] {
            let mut frame = serde_json::json!({
                "type": "request",
                "request_id": req_id,
                "request": { "RequestKernelAccess": { "no_wait": true } }
            });
            if let Some(kernel) = target {
                frame["kernel"] = serde_json::json!(kernel);
            }
            let reply = send_and_read(&mut socket, frame).await;
            assert_eq!(
                reply["error"]["code"], "kernel_access_already_granted",
                "target {target:?} should return already_granted, got: {reply}"
            );
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("This process already has access"),
                "{reply}"
            );
        }

        // 4. An unknown target kernel stays `kernel_access_human_only`.
        let unknown = send_and_read(
            &mut socket,
            serde_json::json!({
                "type": "request",
                "request_id": "req-unknown",
                "kernel": "not-in-inventory",
                "request": { "RequestKernelAccess": {} }
            }),
        )
        .await;
        assert_eq!(
            unknown["error"]["code"], "kernel_access_human_only",
            "{unknown}"
        );
        assert_eq!(
            state.pending_passkey_prompt_count(),
            0,
            "redundant access requests must raise zero approval cards"
        );

        let _ = socket.close(None).await;
        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task exits cleanly")
            .unwrap();
    }

    #[tokio::test]
    async fn owners_agent_reach_status_lists_covered_kernels_and_refuses_redundant_requests_as_already_granted(
    ) {
        let (app, own_daemon_id) = hosted_test_app_with_gateway_inventory();
        let me = crate::runtime::kernel_access::process::inspect(std::process::id())
            .unwrap()
            .0;

        // Register a live owner's Room agent run whose tracked process is this process.
        let session = crate::session::RuntimeSession::new(
            "reach-session",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            &own_daemon_id,
        );
        app.sessions_mut().restore_session(session);
        let agent = crate::agent::AgentInstance::new(
            "reach-agent",
            "reach-agent",
            "reach-session",
            None,
            "claude",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        app.agents_mut().restore_agent(agent);
        let run = app
            .providers_mut()
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    "reach-session",
                    "dev-stub",
                    "claude",
                    "default",
                    "model-1",
                )
                .with_agent_id("reach-agent"),
            )
            .unwrap();
        let run_id = run.run().id().to_string();
        app.providers_mut().mark_run_running(&run_id).unwrap();
        app.provider_process_tracking.write().processes.insert(
            "proc-reach".into(),
            crate::app::TrackedProviderProcess {
                process_id: "proc-reach".into(),
                pid: Some(me.pid),
                identity: Some(me),
                endpoint_identity: None,
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "claude".into(),
                started_at_ms: 1,
                owner_provider_run_ids: vec![run_id],
            },
        );
        let (runtime, router, admission) = transport_parts_from_app(app);
        let state = router.runtime_state();

        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission,
            server,
        ));
        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake should not hang")
        .expect("unix websocket handshake");

        let status_reply = send_and_read(
            &mut socket,
            serde_json::json!({
                "type": "request",
                "request_id": "reach-status",
                "request": { "GetKernelAccessStatus": {} }
            }),
        )
        .await;
        let status = &status_reply["response"]["KernelAccessStatus"]["status"];
        assert_eq!(status["state"], "granted", "{status_reply}");
        assert!(status.get("grant").is_none(), "{status_reply}");
        assert_eq!(status["reason"]["code"], "kernel_access_agent");
        let kernels = status["kernels"]
            .as_array()
            .expect("owner's agent reach status includes covered kernels");
        assert_eq!(kernels.len(), 2, "{kernels:?}");
        assert_eq!(kernels[0]["kernel_id"], own_daemon_id);
        assert_eq!(
            kernels[0]["reason"],
            "local kernel covered by owner's agent reach"
        );
        assert_eq!(kernels[1]["kernel_id"], "k-rent");
        assert_eq!(
            kernels[1]["reason"],
            "owner's kernel covered by owner's agent reach (no new approval needed)"
        );
        assert_eq!(kernels[1]["via"], "hosted");

        for (req_id, target) in [
            ("reach-req-none", None),
            ("reach-req-own", Some(own_daemon_id.as_str())),
            ("reach-req-rent-name", Some("gpu-box")),
            ("reach-req-rent-id", Some("k-rent")),
        ] {
            let mut frame = serde_json::json!({
                "type": "request",
                "request_id": req_id,
                "request": { "RequestKernelAccess": { "no_wait": true } }
            });
            if let Some(kernel) = target {
                frame["kernel"] = serde_json::json!(kernel);
            }
            let reply = send_and_read(&mut socket, frame).await;
            assert_eq!(
                reply["error"]["code"], "kernel_access_already_granted",
                "reach target {target:?} should return already_granted, got: {reply}"
            );
        }
        assert_eq!(
            state.pending_passkey_prompt_count(),
            0,
            "owner's agent redundant access requests must raise zero approval cards"
        );

        let _ = socket.close(None).await;
        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task exits cleanly")
            .unwrap();
    }

    #[tokio::test]
    async fn revoked_self_hosted_pairing_is_excluded_from_status_and_not_treated_as_already_granted(
    ) {
        let mut config = crate::DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("laptop".into());
        let own_daemon_id = config.daemon_id.clone();
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        let (runtime, router, admission) = transport_parts_from_app(app);
        router.kernel_gateway().set_test_kernels_override(Some(vec![
            crate::local::GatewayKernel {
                name: "paired-live".into(),
                kernel_id: "k-paired-live".into(),
                label: "paired-live".into(),
                machine_id: "m-paired-live".into(),
                machine_alias: Some("live-box".into()),
                status: crate::local::GatewayKernelStatus::Online,
                last_seen_ms: 1,
                gateway_ready: true,
                via: crate::local::GatewayKernelVia::SelfHosted,
                protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
                update: crate::local::GatewayKernelUpdate::Current,
                approved_by: None,
            },
            crate::local::GatewayKernel {
                name: "paired-revoked".into(),
                kernel_id: "k-paired-revoked".into(),
                label: "paired-revoked".into(),
                machine_id: "m-paired-revoked".into(),
                machine_alias: Some("revoked-box".into()),
                status: crate::local::GatewayKernelStatus::Unpaired,
                last_seen_ms: 1,
                gateway_ready: true,
                via: crate::local::GatewayKernelVia::SelfHosted,
                protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
                update: crate::local::GatewayKernelUpdate::Current,
                approved_by: None,
            },
        ]));

        let external_peer =
            crate::runtime::kernel_access::process::inspect(unsafe { libc::getppid() as u32 })
                .unwrap()
                .0;
        let state = router.runtime_state();
        state.admit_test_grant("grant-revoked-check", external_peer.clone());

        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection_with_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission,
            server,
            Ok(external_peer.clone()),
        ));
        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake should not hang")
        .expect("unix websocket handshake");

        // Status includes local + active paired kernel, but excludes the revoked (`unpaired`) pairing.
        let status_reply = send_and_read(
            &mut socket,
            serde_json::json!({
                "type": "request",
                "request_id": "status-revoked-check",
                "request": { "GetKernelAccessStatus": { "holder_pid": external_peer.pid } }
            }),
        )
        .await;
        let status = &status_reply["response"]["KernelAccessStatus"]["status"];
        assert_eq!(status["state"], "granted", "{status_reply}");
        let kernels = status["kernels"]
            .as_array()
            .expect("granted status includes covered kernels");
        assert_eq!(
            kernels.len(),
            2,
            "unpaired kernel must be excluded: {kernels:?}"
        );
        assert_eq!(kernels[0]["kernel_id"], own_daemon_id);
        assert_eq!(kernels[1]["kernel_id"], "k-paired-live");
        assert_eq!(
            kernels[1]["reason"],
            "paired kernel covered by active access grant (no new approval needed)"
        );
        assert_eq!(kernels[1]["via"], "self_hosted");
        assert!(
            kernels
                .iter()
                .all(|entry| entry["kernel_id"] != "k-paired-revoked"),
            "revoked pairing must not appear in covered kernels: {kernels:?}"
        );

        // Active paired kernel returns `kernel_access_already_granted`.
        let active_req = send_and_read(
            &mut socket,
            serde_json::json!({
                "type": "request",
                "request_id": "req-active-paired",
                "kernel": "paired-live",
                "request": { "RequestKernelAccess": { "no_wait": true } }
            }),
        )
        .await;
        assert_eq!(
            active_req["error"]["code"], "kernel_access_already_granted",
            "{active_req}"
        );

        // Revoked pairing (by id, name, or machine_alias) is NOT treated as already granted:
        // it stays on the existing non-covered refusal path instead of claiming access exists.
        for (req_id, target) in [
            ("req-revoked-id", "k-paired-revoked"),
            ("req-revoked-name", "paired-revoked"),
            ("req-revoked-machine", "revoked-box"),
        ] {
            let reply = send_and_read(
                &mut socket,
                serde_json::json!({
                    "type": "request",
                    "request_id": req_id,
                    "kernel": target,
                    "request": { "RequestKernelAccess": { "no_wait": true } }
                }),
            )
            .await;
            assert_eq!(
                reply["error"]["code"], "kernel_access_human_only",
                "revoked pairing target `{target}` must not return already_granted: {reply}"
            );
        }
        assert_eq!(state.pending_passkey_prompt_count(), 0);

        let _ = socket.close(None).await;
        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task exits cleanly")
            .unwrap();
    }

    #[test]
    fn same_namespace_owner_peer_reads_local_daemon_health_without_grant_but_not_other_requests() {
        crate::test_support::isolated_env_test!();
        // Point all provider harness overrides at non-matching dummy paths so host provider
        // binaries in the test runner's ancestry cannot masquerade as an external agent.
        let dummy = crate::test_temp_dir::TestTempDir::new("owner-health-dummy-bins");
        for (var, name) in [
            ("CHARIOX_CODEX_BIN", "codex"),
            ("CHARIOX_CLAUDE_BIN", "claude"),
            ("CHARIOX_OPENCODE_BIN", "opencode"),
            ("CHARIOX_ANTIGRAVITY_BIN", "agy"),
        ] {
            let bin = dummy.path().join(name);
            std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            std::env::set_var(var, &bin);
        }

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (runtime, router, admission) = test_transport_parts();
                let (client, server) = tokio::net::UnixStream::pair().unwrap();
                let server_task =
                    tokio::spawn(serve_connection(runtime, router, admission, server));

                let (mut socket, _) = tokio::time::timeout(
                    Duration::from_secs(5),
                    client_async("ws://localhost/", client),
                )
                .await
                .expect("handshake should not hang")
                .expect("same-namespace same-UID peer should complete websocket handshake");

                let health_req = serde_json::json!({
                    "type": "request",
                    "request_id": "req-local-health",
                    "request": { "GetDaemonHealth": null }
                });
                socket
                    .send(Message::Text(health_req.to_string().into()))
                    .await
                    .unwrap();
                let reply = read_json_response(&mut socket).await;
                assert_eq!(reply["type"], "response", "{reply}");
                assert_eq!(reply["request_id"], "req-local-health", "{reply}");
                assert!(
                    reply["error"].is_null(),
                    "same-machine owner diagnostic shell must be able to read local GetDaemonHealth, got: {reply}"
                );
                assert!(
                    reply["response"]["DaemonHealth"]["projection"].is_object(),
                    "expected DaemonHealth projection payload, got: {reply}"
                );

                // Non-health requests on the same socket must still be refused without a grant.
                let list_req = serde_json::json!({
                    "type": "request",
                    "request_id": "req-list-after-health",
                    "request": { "ListSessions": null }
                });
                socket
                    .send(Message::Text(list_req.to_string().into()))
                    .await
                    .unwrap();
                let list_reply = read_json_response(&mut socket).await;
                assert_eq!(
                    list_reply["error"]["code"], "kernel_access_not_covered",
                    "local diagnostic health must not grant access to ListSessions: {list_reply}"
                );

                // Remote gateway GetDaemonHealth must still require an active grant.
                let remote_health_req = serde_json::json!({
                    "type": "request",
                    "request_id": "req-remote-health",
                    "kernel": "other-kernel",
                    "request": { "GetDaemonHealth": null }
                });
                socket
                    .send(Message::Text(remote_health_req.to_string().into()))
                    .await
                    .unwrap();
                let remote_reply = read_json_response(&mut socket).await;
                assert_eq!(
                    remote_reply["error"]["code"], "kernel_access_not_covered",
                    "remote GetDaemonHealth must still require grant coverage: {remote_reply}"
                );

                let _ = socket.close(None).await;
                tokio::time::timeout(Duration::from_secs(5), server_task)
                    .await
                    .expect("server task should exit promptly after close")
                    .unwrap();
            });
    }

    #[test]
    fn uncovered_provider_harness_peer_cannot_read_local_daemon_health_without_grant() {
        crate::test_support::isolated_env_test!();
        // Configure the current test binary as the installed Codex harness so the peer sits
        // inside an unapproved external agent process.
        let current_exe = std::env::current_exe().unwrap();
        std::env::set_var("CHARIOX_CODEX_BIN", &current_exe);

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (runtime, router, admission) = test_transport_parts();
                let (client, server) = tokio::net::UnixStream::pair().unwrap();
                let server_task =
                    tokio::spawn(serve_connection(runtime, router, admission, server));

                let (mut socket, _) = tokio::time::timeout(
                    Duration::from_secs(5),
                    client_async("ws://localhost/", client),
                )
                .await
                .expect("handshake should not hang")
                .expect("same-namespace same-UID peer should complete websocket handshake");

                let health_req = serde_json::json!({
                    "type": "request",
                    "request_id": "req-agent-health",
                    "request": { "GetDaemonHealth": null }
                });
                socket
                    .send(Message::Text(health_req.to_string().into()))
                    .await
                    .unwrap();
                let reply = read_json_response(&mut socket).await;
                assert_eq!(
                    reply["error"]["code"], "kernel_access_not_covered",
                    "unapproved provider harness must remain refused for GetDaemonHealth: {reply}"
                );

                let _ = socket.close(None).await;
                tokio::time::timeout(Duration::from_secs(5), server_task)
                    .await
                    .expect("server task should exit promptly after close")
                    .unwrap();
            });
    }

    #[tokio::test]
    async fn separate_pid_namespace_refuses_daemon_health_with_local_only() {
        let (runtime, router, admission) = test_transport_parts();
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection_with_peer(
            runtime,
            router,
            admission,
            server,
            Err(PeerIdentityError::SeparatePidNamespace),
        ));

        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake should not hang")
        .expect("handshake should succeed");

        let health_req = serde_json::json!({
            "type": "request",
            "request_id": "req-sep-ns-health",
            "request": { "GetDaemonHealth": null }
        });
        socket
            .send(Message::Text(health_req.to_string().into()))
            .await
            .unwrap();
        let reply = read_json_response(&mut socket).await;
        assert_eq!(
            reply["error"]["code"], "kernel_access_local_only",
            "separate PID namespace must stay refused for GetDaemonHealth: {reply}"
        );

        let _ = socket.close(None).await;
        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task should exit promptly after close")
            .unwrap();
    }

    #[test]
    fn row_1475_unlinked_local_owner_shell_can_start_poll_and_connect_cloud_login_without_grant() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let temp = crate::test_temp_dir::TestTempDir::new("row-1475-unlinked-cloud");
        std::env::set_var("CHARIOX_HOME", temp.path());

        let mut config = crate::DaemonConfig::for_tests();
        config.daemon_id = "kernel-unlinked-1475".into();
        config.host_machine_id = "machine-unlinked-1475".into();
        config.user_config.state.path = Some(
            temp.path()
                .join("kernel-unlinked-1475")
                .join("state.db")
                .to_string_lossy()
                .into_owned(),
        );
        let key_thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let claims = {
            use base64::Engine;
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
                serde_json::json!({
                    "realm_id": "realm-1475",
                    "aud": "wss://relay.example.test/",
                    "public_key_thumbprint": key_thumbprint,
                    "exp": 4102444800_u64
                })
                .to_string(),
            )
        };
        let profile_json = serde_json::json!({
            "email": "owner@example.test",
            "accountId": "account-1475",
            "userId": "owner-1475",
            "accountSlug": "owner-1475",
            "realmId": "realm-1475",
            "relayUrl": "wss://relay.example.test/",
            "issuerId": "issuer-1475",
            "kernelId": "kernel-unlinked-1475",
            "machineId": "machine-unlinked-1475",
            "publicKeyThumbprint": key_thumbprint,
        });
        let mock_cloud_url = api_url.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                reader.read_line(&mut req_line).unwrap();
                let path = req_line.split_whitespace().nth(1).unwrap_or("");
                let mut content_len = 0usize;
                let mut header = String::new();
                while reader.read_line(&mut header).is_ok() {
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = header.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    header.clear();
                }
                if content_len > 0 {
                    let mut body = vec![0u8; content_len];
                    let _ = reader.read_exact(&mut body);
                }
                let payload = match path {
                    "/auth/device/start" => serde_json::json!({
                        "deviceCode": "device-1475",
                        "userCode": "LINK-1475",
                        "verificationUrl": format!("{mock_cloud_url}/activate?user_code=LINK-1475"),
                        "expiresAt": "2099-01-01T00:00:00Z",
                        "intervalSeconds": 1
                    }),
                    "/auth/device/poll" => serde_json::json!({
                        "status": "approved",
                        "kernelCredential": "synthetic-kernel-grant-1475",
                        "profile": profile_json
                    }),
                    "/relay/token" => serde_json::json!({
                        "token": format!("header.{claims}.signature"),
                        "expiresAt": "2099-01-01T00:00:00Z"
                    }),
                    other => panic!("unexpected mock cloud path: {other}"),
                };
                let body = payload.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let app = DaemonApp::bootstrap(config).unwrap();
                let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
                    Arc::new(Mutex::new(app)),
                    crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
                ));
                let runtime =
                    Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
                let admission = InboundRequestAdmission::new(CONNECTION_INBOUND_REQUEST_LIMIT);
                let (client, server_sock) = tokio::net::UnixStream::pair().unwrap();
                let server_task =
                    tokio::spawn(serve_connection(runtime, router, admission, server_sock));

                let (mut socket, _) = tokio::time::timeout(
                    Duration::from_secs(5),
                    client_async("ws://localhost/", client),
                )
                .await
                .expect("handshake should not hang")
                .expect("same-namespace same-UID peer should complete websocket handshake");

                // Unlinked status checks work without a grant.
                for (id, request) in [
                    ("req-cloud-status", serde_json::json!({ "CloudRelayStatus": null })),
                    ("req-relay-status", serde_json::json!({ "RelayStatus": null })),
                ] {
                    socket
                        .send(Message::Text(
                            serde_json::json!({ "type": "request", "request_id": id, "request": request })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                    let reply = read_json_response(&mut socket).await;
                    assert!(
                        reply["error"].is_null(),
                        "{id} should succeed on unlinked kernel without grant, got: {reply}"
                    );
                }

                // LogoutCloudRelay, ListSessions, and remote StartCloudRelayLogin stay refused even while unlinked.
                for (id, frame) in [
                    (
                        "req-unlinked-logout",
                        serde_json::json!({ "type": "request", "request_id": "req-unlinked-logout", "request": { "LogoutCloudRelay": {} } }),
                    ),
                    (
                        "req-unlinked-sessions",
                        serde_json::json!({ "type": "request", "request_id": "req-unlinked-sessions", "request": { "ListSessions": null } }),
                    ),
                    (
                        "req-remote-cloud-login",
                        serde_json::json!({ "type": "request", "request_id": "req-remote-cloud-login", "kernel": "other-kernel", "request": { "StartCloudRelayLogin": { "api_url": api_url } } }),
                    ),
                ] {
                    socket
                        .send(Message::Text(frame.to_string().into()))
                        .await
                        .unwrap();
                    let reply = read_json_response(&mut socket).await;
                    assert_eq!(
                        reply["error"]["code"], "kernel_access_not_covered",
                        "{id} must stay refused without grant, got: {reply}"
                    );
                }

                // Step 1: StartCloudRelayLogin succeeds on unlinked kernel.
                socket
                    .send(Message::Text(
                        serde_json::json!({
                            "type": "request",
                            "request_id": "req-start-login",
                            "request": { "StartCloudRelayLogin": { "api_url": api_url } }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                let start_reply = read_json_response(&mut socket).await;
                assert!(
                    start_reply["error"].is_null(),
                    "StartCloudRelayLogin should succeed on unlinked kernel, got: {start_reply}"
                );
                assert_eq!(
                    start_reply["response"]["CloudRelayLoginStarted"]["login"]["device_code"],
                    "device-1475"
                );

                // Step 2: PollCloudRelayLogin approves & persists the Cloud profile.
                socket
                    .send(Message::Text(
                        serde_json::json!({
                            "type": "request",
                            "request_id": "req-poll-login",
                            "request": {
                                "PollCloudRelayLogin": {
                                    "api_url": api_url,
                                    "device_code": "device-1475"
                                }
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                let poll_reply = read_json_response(&mut socket).await;
                assert!(
                    poll_reply["error"].is_null(),
                    "PollCloudRelayLogin should succeed on unlinked kernel, got: {poll_reply}"
                );
                assert_eq!(
                    poll_reply["response"]["CloudRelayLoginPolled"]["result"]["status"],
                    "approved"
                );

                // Step 3: ConnectCloudRelay finishes bringing the newly linked kernel online.
                socket
                    .send(Message::Text(
                        serde_json::json!({
                            "type": "request",
                            "request_id": "req-connect-cloud",
                            "request": { "ConnectCloudRelay": null }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                let connect_reply = read_json_response(&mut socket).await;
                assert!(
                    connect_reply["error"].is_null(),
                    "ConnectCloudRelay should finish initial bootstrap, got: {connect_reply}"
                );

                // Once linked & connected, the unlinked bootstrap window closes immediately.
                for (id, request) in [
                    (
                        "req-post-link-start",
                        serde_json::json!({ "StartCloudRelayLogin": { "api_url": api_url } }),
                    ),
                    (
                        "req-post-link-poll",
                        serde_json::json!({ "PollCloudRelayLogin": { "api_url": api_url, "device_code": "device-1475" } }),
                    ),
                    (
                        "req-post-link-connect",
                        serde_json::json!({ "ConnectCloudRelay": null }),
                    ),
                    (
                        "req-post-link-status",
                        serde_json::json!({ "CloudRelayStatus": null }),
                    ),
                ] {
                    socket
                        .send(Message::Text(
                            serde_json::json!({ "type": "request", "request_id": id, "request": request })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                    let reply = read_json_response(&mut socket).await;
                    assert_eq!(
                        reply["error"]["code"], "kernel_access_not_covered",
                        "{id} must be refused once kernel is linked, got: {reply}"
                    );
                }

                let _ = socket.close(None).await;
                tokio::time::timeout(Duration::from_secs(5), server_task)
                    .await
                    .expect("server task should exit promptly after close")
                    .unwrap();
            });

        let _ = server.join();
    }

    #[test]
    fn row_1475_provider_harness_cannot_use_unlinked_cloud_bootstrap() {
        crate::test_support::isolated_env_test!();
        let current_exe = std::env::current_exe().unwrap();
        std::env::set_var("CHARIOX_CODEX_BIN", &current_exe);

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (runtime, router, admission) = test_transport_parts();
                let (client, server) = tokio::net::UnixStream::pair().unwrap();
                let server_task =
                    tokio::spawn(serve_connection(runtime, router, admission, server));

                let (mut socket, _) = tokio::time::timeout(
                    Duration::from_secs(5),
                    client_async("ws://localhost/", client),
                )
                .await
                .expect("handshake should not hang")
                .expect("same-namespace same-UID peer should complete websocket handshake");

                for (id, request) in [
                    (
                        "req-agent-start-cloud",
                        serde_json::json!({ "StartCloudRelayLogin": { "api_url": "https://cloud.example.test" } }),
                    ),
                    (
                        "req-agent-cloud-status",
                        serde_json::json!({ "CloudRelayStatus": null }),
                    ),
                ] {
                    socket
                        .send(Message::Text(
                            serde_json::json!({ "type": "request", "request_id": id, "request": request })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                    let reply = read_json_response(&mut socket).await;
                    assert_eq!(
                        reply["error"]["code"], "kernel_access_not_covered",
                        "unapproved provider harness must stay refused for {id}: {reply}"
                    );
                }

                let _ = socket.close(None).await;
                tokio::time::timeout(Duration::from_secs(5), server_task)
                    .await
                    .expect("server task should exit promptly after close")
                    .unwrap();
            });
    }

    #[test]
    fn row_1475_private_relay_and_separate_pid_namespace_refuse_cloud_bootstrap() {
        crate::test_support::isolated_env_test!();

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                // Case 1: kernel already configured with a private self-hosted relay.
                let mut private_config = crate::DaemonConfig::for_tests();
                private_config.relay_url = Some("wss://private-relay.example.test".into());
                private_config.relay_token = Some("synthetic-private-token".into());
                let app = DaemonApp::bootstrap(private_config).unwrap();
                let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
                    Arc::new(Mutex::new(app)),
                    crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
                ));
                let runtime =
                    Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
                let admission = InboundRequestAdmission::new(CONNECTION_INBOUND_REQUEST_LIMIT);
                let (client, server) = tokio::net::UnixStream::pair().unwrap();
                let server_task =
                    tokio::spawn(serve_connection(runtime, router, admission, server));

                let (mut socket, _) = tokio::time::timeout(
                    Duration::from_secs(5),
                    client_async("ws://localhost/", client),
                )
                .await
                .expect("handshake should not hang")
                .expect("handshake should succeed");
                socket
                    .send(Message::Text(
                        serde_json::json!({
                            "type": "request",
                            "request_id": "req-private-start-cloud",
                            "request": { "StartCloudRelayLogin": { "api_url": "https://cloud.example.test" } }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                let reply = read_json_response(&mut socket).await;
                assert_eq!(
                    reply["error"]["code"], "kernel_access_not_covered",
                    "private-relay kernel must refuse unlinked cloud bootstrap: {reply}"
                );
                let _ = socket.close(None).await;
                tokio::time::timeout(Duration::from_secs(5), server_task)
                    .await
                    .expect("server task should exit promptly after close")
                    .unwrap();

                // Case 2: separate PID namespace (provider sandbox) must stay refused with local_only.
                let (runtime, router, admission) = test_transport_parts();
                let (client, server) = tokio::net::UnixStream::pair().unwrap();
                let server_task = tokio::spawn(serve_connection_with_peer(
                    runtime,
                    router,
                    admission,
                    server,
                    Err(PeerIdentityError::SeparatePidNamespace),
                ));
                let (mut socket, _) = tokio::time::timeout(
                    Duration::from_secs(5),
                    client_async("ws://localhost/", client),
                )
                .await
                .expect("handshake should not hang")
                .expect("handshake should succeed");
                socket
                    .send(Message::Text(
                        serde_json::json!({
                            "type": "request",
                            "request_id": "req-sep-ns-cloud-login",
                            "request": { "StartCloudRelayLogin": { "api_url": "https://cloud.example.test" } }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                let reply = read_json_response(&mut socket).await;
                assert_eq!(
                    reply["error"]["code"], "kernel_access_local_only",
                    "separate PID namespace must stay refused for StartCloudRelayLogin: {reply}"
                );
                let _ = socket.close(None).await;
                tokio::time::timeout(Duration::from_secs(5), server_task)
                    .await
                    .expect("server task should exit promptly after close")
                    .unwrap();
            });
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod no_wait_tests {
    use super::*;

    fn parent_peer_identity() -> ProcessIdentity {
        let parent_pid = unsafe { libc::getppid() as u32 };
        assert!(parent_pid > 1, "expected a live parent process");
        crate::runtime::kernel_access::process::inspect(parent_pid)
            .expect("inspect live parent process")
            .0
    }

    fn test_runtime_state(
        label: &str,
    ) -> (
        crate::test_temp_dir::TestTempDir,
        crate::runtime::router::CommandRouter,
        crate::runtime::state::KernelRuntimeState,
    ) {
        let temp = crate::test_temp_dir::TestTempDir::new(label);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config_path = temp.path().join("config.toml");
        config.user_config.credential_vault.path = temp
            .path()
            .join("vault.json")
            .to_string_lossy()
            .into_owned();
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            32,
        );
        let state = router.runtime_state();
        (temp, router, state)
    }

    #[tokio::test]
    async fn no_wait_registers_card_before_returning_pending() {
        let (_temp, router, state) = test_runtime_state("no-wait-registers-card");
        let peer = parent_peer_identity();
        let request = crate::local::RequestKernelAccessRequest {
            reason: None,
            holder_pid: Some(peer.pid),
            term: Some(crate::local::KernelAccessTerm::Minutes(15)),
            no_wait: true,
            durable: false,
            reattach_only: false,
        };
        let seq_before = state.person_inbox_change_sequence();
        let response = submit_without_waiting(&router, &state, &peer, &request)
            .await
            .expect("no-wait request should return pending status");
        match response {
            crate::local::LocalDaemonResponse::KernelAccessStatus { status } => {
                assert_eq!(status.state, crate::local::KernelAccessHolderState::Pending);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        // Without yielding to any background task, the access card must already be registered
        // in PersonInbox and have advanced the inbox change sequence.
        assert!(
            state.person_inbox_change_sequence() > seq_before,
            "person_inbox_change_sequence must advance before --no-wait returns pending"
        );
        let owner = state.kernel_owner_user_id();
        let caller = KernelCaller {
            user_id: Some(owner),
            ..KernelCaller::for_source(&KernelCommandSource::LocalIpc)
        };
        let inbox = crate::runtime::person_inbox::execute_person_inbox_request(&state, &caller)
            .expect("GetPersonInbox should succeed");
        let cards = match inbox {
            crate::local::LocalDaemonResponse::PersonInbox { cards, .. } => cards,
            other => panic!("unexpected inbox response: {other:?}"),
        };
        assert!(
            cards.iter().any(|card| card.card_id.ends_with("-grant")),
            "access card must already be present in PersonInbox when --no-wait returns pending: {cards:?}"
        );
    }

    #[tokio::test]
    async fn no_wait_surfaces_card_registration_error_and_clears_pending() {
        crate::test_support::isolated_env_test!();
        let (_temp, router, state) = test_runtime_state("no-wait-surfaces-error");
        let peer = parent_peer_identity();
        let request = crate::local::RequestKernelAccessRequest {
            reason: None,
            holder_pid: Some(peer.pid),
            term: Some(crate::local::KernelAccessTerm::Minutes(15)),
            no_wait: true,
            durable: false,
            reattach_only: false,
        };
        crate::runtime::state::force_open_access_decision_error_for_test(
            "simulated access card registration failure",
        );
        let err = submit_without_waiting(&router, &state, &peer, &request)
            .await
            .expect_err("card registration failure must be returned to --no-wait caller");
        assert!(
            err.message
                .contains("simulated access card registration failure"),
            "unexpected error: {err:?}"
        );
        let status = state
            .kernel_access_status(&peer, Some(peer.pid))
            .expect("status lookup after failed registration");
        assert_eq!(
            status.state,
            crate::local::KernelAccessHolderState::Ended,
            "failed --no-wait registration must not leave a stuck pending state: {status:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn no_wait_refuses_transient_timeout_holder_and_keeps_card_under_long_lived_ancestor() {
        use std::path::Path;
        use std::time::{Duration, Instant};

        struct TreeCleanup {
            guard: std::process::Child,
            pids: Vec<u32>,
        }
        impl Drop for TreeCleanup {
            fn drop(&mut self) {
                for &pid in &self.pids {
                    let _ = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                }
                let _ = self.guard.kill();
                let _ = self.guard.wait();
            }
        }

        let (_temp, router, state) = test_runtime_state("no-wait-timeout-wrapper");
        let guard = crate::process_spawn::command("sh")
            .args([
                "-c",
                r#"sh -c 'timeout 60 sh -c "sleep 60 & wait"; sleep 60' & wait"#,
            ])
            .spawn()
            .unwrap();
        let guard_id = crate::runtime::kernel_access::process::inspect(guard.id())
            .unwrap()
            .0;
        let mut cleanup = TreeCleanup {
            guard,
            pids: Vec::new(),
        };
        let started = Instant::now();
        let (peer, subshell, wrapper, long_lived) = loop {
            let below = crate::runtime::kernel_access::process::descendants(&guard_id);
            if let Some(peer) = below.iter().find(|p| p.executable.ends_with("/sleep")) {
                if let Ok(chain) = crate::runtime::kernel_access::process::ancestry(peer) {
                    if chain.len() >= 5 && chain[4] == guard_id {
                        break (
                            chain[0].clone(),
                            chain[1].clone(),
                            chain[2].clone(),
                            chain[3].clone(),
                        );
                    }
                }
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "timeout wrapper process tree did not settle"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        cleanup.pids = vec![peer.pid, subshell.pid, wrapper.pid, long_lived.pid];
        assert_eq!(
            Path::new(&wrapper.executable)
                .file_name()
                .and_then(|s| s.to_str()),
            Some("timeout")
        );

        let owner = state.kernel_owner_user_id();
        let caller = KernelCaller {
            user_id: Some(owner),
            ..KernelCaller::for_source(&KernelCommandSource::LocalIpc)
        };
        let inbox_grant_cards =
            || match crate::runtime::person_inbox::execute_person_inbox_request(&state, &caller)
                .expect("GetPersonInbox should succeed")
            {
                crate::local::LocalDaemonResponse::PersonInbox { cards, .. } => cards
                    .into_iter()
                    .filter(|card| card.card_id.ends_with("-grant"))
                    .collect::<Vec<_>>(),
                other => panic!("unexpected inbox response: {other:?}"),
            };

        // 1. Exact row 1352 chain (`runuser -> timeout -> chariox`): must fail fast with
        // `kernel_access_holder_unavailable` and raise zero PersonInbox cards.
        {
            let _above =
                crate::runtime::kernel_access::process::fault::inject(long_lived.pid, libc::EPERM);
            let seq_before = state.person_inbox_change_sequence();
            let req = crate::local::RequestKernelAccessRequest {
                reason: Some("row 1352 durable no-wait under timeout".into()),
                holder_pid: None,
                term: Some(crate::local::KernelAccessTerm::UntilHolderExits),
                no_wait: true,
                durable: true,
                reattach_only: false,
            };
            let err = submit_without_waiting(&router, &state, &subshell, &req)
                .await
                .expect_err("transient timeout holder without ancestor must be refused");
            assert_eq!(err.code, "kernel_access_holder_unavailable", "{err:?}");
            assert!(err.message.contains("--holder-pid"), "{err:?}");
            assert_eq!(state.person_inbox_change_sequence(), seq_before);
            assert!(inbox_grant_cards().is_empty());

            // Explicitly naming `timeout` via `--holder-pid` is also refused.
            let explicit_req = crate::local::RequestKernelAccessRequest {
                holder_pid: Some(wrapper.pid),
                ..req
            };
            let explicit_err = submit_without_waiting(&router, &state, &subshell, &explicit_req)
                .await
                .expect_err("explicit --holder-pid pointing to timeout must be refused");
            assert_eq!(
                explicit_err.code, "kernel_access_holder_unavailable",
                "{explicit_err:?}"
            );
            assert!(inbox_grant_cards().is_empty());
        }

        // 2. With a long-lived ancestor above `timeout`, `--no-wait` skips `timeout` to
        // `long_lived`, and the approval card stays visible after `peer`, `subshell`, and
        // `timeout` exit.
        let _above_long_lived =
            crate::runtime::kernel_access::process::fault::inject(guard_id.pid, libc::EPERM);
        let req = crate::local::RequestKernelAccessRequest {
            reason: Some("row 1352 skip timeout to long-lived parent".into()),
            holder_pid: None,
            term: Some(crate::local::KernelAccessTerm::UntilHolderExits),
            no_wait: true,
            durable: true,
            reattach_only: false,
        };
        let response = submit_without_waiting(&router, &state, &peer, &req)
            .await
            .expect("no-wait under timeout with long-lived ancestor should return pending");
        let status = match response {
            crate::local::LocalDaemonResponse::KernelAccessStatus { status } => status,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(status.state, crate::local::KernelAccessHolderState::Pending);
        assert_eq!(
            status.holder_pid, long_lived.pid,
            "holder must be long_lived, not timeout wrapper"
        );
        assert_eq!(inbox_grant_cards().len(), 1);

        // Terminate peer, subshell, and timeout while long_lived stays alive.
        for pid in [peer.pid, subshell.pid, wrapper.pid] {
            let _ = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        let wait_exit = Instant::now();
        while !wrapper.gone() {
            assert!(
                wait_exit.elapsed() < Duration::from_secs(5),
                "timeout wrapper did not exit"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(long_lived.alive(), "long_lived ancestor should still run");
        assert_eq!(
            inbox_grant_cards().len(),
            1,
            "approval card must remain live after transient timeout wrapper exits"
        );
        let still_pending = state
            .kernel_access_status(&long_lived, Some(long_lived.pid))
            .expect("status for long_lived");
        assert_eq!(
            still_pending.state,
            crate::local::KernelAccessHolderState::Pending
        );

        // Once long_lived actually exits, the card clears and audit records holder exit.
        drop(cleanup);
        let wait_clear = Instant::now();
        while !inbox_grant_cards().is_empty() {
            assert!(
                wait_clear.elapsed() < Duration::from_secs(5),
                "approval card should clear once long_lived holder exits"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[test]
    fn row3296_separate_cli_subprocesses_under_same_external_grant_share_command_cache_id() {
        let request = crate::local::LocalDaemonRequest::CreateSession(
            crate::session::CreateSessionRequest::new("ws", "wt"),
        );
        let caller_a = crate::runtime::command::KernelCaller {
            caller_id: "grant-alpha".into(),
            caller_kind: crate::runtime::command::KernelCallerKind::LocalClient,
            user_id: Some("local".into()),
            connection_class: Some(KernelConnectionClass::ExternalAgent),
            ..crate::runtime::command::KernelCaller::default()
        };
        let caller_b = crate::runtime::command::KernelCaller {
            caller_id: "grant-beta".into(),
            ..caller_a.clone()
        };
        let cmd_a = KernelCommand::from_local_request_with_caller(
            "ext-agent-note-1",
            KernelCommandSource::LocalIpc,
            caller_a,
            None,
            None,
            &request,
        );
        let cmd_b = KernelCommand::from_local_request_with_caller(
            "ext-agent-note-1",
            KernelCommandSource::LocalIpc,
            caller_b,
            None,
            None,
            &request,
        );
        let cli_child_1 = ProcessIdentity {
            pid: 41_001,
            uid: 1000,
            start: 99_001,
            version: 0,
            executable: "/usr/bin/node".into(),
        };
        let cli_child_2 = ProcessIdentity {
            pid: 41_088,
            uid: 1000,
            start: 99_055,
            version: 0,
            executable: "/usr/bin/node".into(),
        };
        let other_uid = ProcessIdentity {
            uid: 1001,
            ..cli_child_1.clone()
        };
        assert_eq!(
            command_cache_id(&cli_child_1, &cmd_a),
            command_cache_id(&cli_child_2, &cmd_a),
            "two CLI subprocesses under the same external grant must share one command cache key"
        );
        assert_ne!(
            command_cache_id(&cli_child_1, &cmd_a),
            command_cache_id(&cli_child_1, &cmd_b),
            "different external grants must never share a command cache key"
        );
        assert_ne!(
            command_cache_id(&cli_child_1, &cmd_a),
            command_cache_id(&other_uid, &cmd_a),
            "different OS UIDs must never share a command cache key"
        );
    }

    async fn read_json_response_or_close(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>,
    ) -> Option<Value> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match socket.next().await {
                    Some(Ok(Message::Text(text))) => {
                        break Some(serde_json::from_str(&text).expect("valid JSON frame"));
                    }
                    Some(Ok(Message::Ping(_)) | Ok(Message::Pong(_))) => continue,
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break None,
                    other => panic!("expected text response frame or close, got {other:?}"),
                }
            }
        })
        .await
        .expect("response before timeout")
    }

    async fn send_unix_frame_as_peer_or_close(
        runtime: Arc<KernelTransportRuntime>,
        router: Arc<CommandRouter>,
        admission: InboundRequestAdmission,
        peer: ProcessIdentity,
        frame: Value,
    ) -> Option<Value> {
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection_with_peer(
            runtime,
            router,
            admission,
            server,
            Ok(peer),
        ));
        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake timeout")
        .expect("handshake ok");
        socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .unwrap();
        let reply = read_json_response_or_close(&mut socket).await;
        let _ = socket.close(None).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), server_task).await;
        reply
    }

    async fn send_unix_request_as_peer_or_close(
        runtime: Arc<KernelTransportRuntime>,
        router: Arc<CommandRouter>,
        admission: InboundRequestAdmission,
        peer: ProcessIdentity,
        command_id: &str,
        request: Value,
    ) -> Option<Value> {
        let frame = serde_json::json!({
            "type": "request",
            "request_id": format!("req-{command_id}"),
            "command_id": command_id,
            "request": request,
        });
        send_unix_frame_as_peer_or_close(runtime, router, admission, peer, frame).await
    }

    async fn send_unix_request_as_peer(
        runtime: Arc<KernelTransportRuntime>,
        router: Arc<CommandRouter>,
        admission: InboundRequestAdmission,
        peer: ProcessIdentity,
        command_id: &str,
        request: Value,
    ) -> Value {
        send_unix_request_as_peer_or_close(runtime, router, admission, peer, command_id, request)
            .await
            .expect("expected JSON response frame")
    }

    struct ProcessTreeGuard {
        guard_stdin: Option<std::process::ChildStdin>,
        guard_child: std::process::Child,
        pids: Vec<u32>,
    }

    impl Drop for ProcessTreeGuard {
        fn drop(&mut self) {
            drop(self.guard_stdin.take());
            for &pid in &self.pids {
                let _ = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
            let _ = self.guard_child.kill();
            let _ = self.guard_child.wait();
        }
    }

    /// Spawns `test_pid -> guard_sh -> { holder_a -> { cli_1, cli_2 }, holder_b }` and
    /// stops ancestry inspection at `guard_sh` via `fault::inject(guard_pid, EPERM)`, so
    /// `cli_1`, `cli_2`, `holder_a`, and `holder_b` appear as real external processes outside
    /// this in-process kernel test binary. Each shell prints its own PID after `execve` and
    /// blocks on an inherited pipe fd so `/proc/<pid>/exe` never changes after `inspect`.
    fn spawn_external_agent_process_tree() -> (
        ProcessTreeGuard,
        crate::runtime::kernel_access::process::fault::Fault,
        ProcessIdentity,
        ProcessIdentity,
        ProcessIdentity,
        ProcessIdentity,
    ) {
        use std::io::BufRead;
        let script = r#"exec 3<&0
sh -c "sh -c 'echo C1 \$\$; read _ <&3' & sh -c 'echo C2 \$\$; read _ <&3' & echo A \$\$; wait" &
sh -c "echo B \$\$; read _ <&3" &
wait
"#;
        let mut guard_child = std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn external agent tree");
        let guard_pid = guard_child.id();
        let guard_stdin = guard_child.stdin.take();
        let mut reader = std::io::BufReader::new(guard_child.stdout.take().unwrap());
        let mut holder_a_pid = None;
        let mut cli_1_pid = None;
        let mut cli_2_pid = None;
        let mut holder_b_pid = None;
        for _ in 0..4 {
            let mut line = String::new();
            reader.read_line(&mut line).expect("read pid line");
            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts.as_slice() {
                ["A", h] => holder_a_pid = Some(h.parse::<u32>().unwrap()),
                ["C1", c1] => cli_1_pid = Some(c1.parse::<u32>().unwrap()),
                ["C2", c2] => cli_2_pid = Some(c2.parse::<u32>().unwrap()),
                ["B", h] => holder_b_pid = Some(h.parse::<u32>().unwrap()),
                other => panic!("unexpected pid line: {other:?}"),
            }
        }
        let holder_a_pid = holder_a_pid.unwrap();
        let cli_1_pid = cli_1_pid.unwrap();
        let cli_2_pid = cli_2_pid.unwrap();
        let holder_b_pid = holder_b_pid.unwrap();
        let guard = ProcessTreeGuard {
            guard_stdin,
            guard_child,
            pids: vec![cli_1_pid, cli_2_pid, holder_a_pid, holder_b_pid],
        };
        let holder_a = crate::runtime::kernel_access::process::inspect(holder_a_pid)
            .unwrap()
            .0;
        let cli_1 = crate::runtime::kernel_access::process::inspect(cli_1_pid)
            .unwrap()
            .0;
        let cli_2 = crate::runtime::kernel_access::process::inspect(cli_2_pid)
            .unwrap()
            .0;
        let holder_b = crate::runtime::kernel_access::process::inspect(holder_b_pid)
            .unwrap()
            .0;
        let fault = crate::runtime::kernel_access::process::fault::inject(guard_pid, libc::EPERM);
        (guard, fault, holder_a, cli_1, cli_2, holder_b)
    }

    async fn boot_persistent_unix_kernel(
        config: &crate::DaemonConfig,
        counter_path: &std::path::Path,
    ) -> (
        Arc<KernelTransportRuntime>,
        Arc<CommandRouter>,
        InboundRequestAdmission,
    ) {
        let app = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match crate::test_support::bootstrap_authenticated_app(config.clone()) {
                    Ok(app) => return app,
                    Err(crate::error::DaemonError::LocalTransport {
                        operation: "durable_state.acquire_owner",
                        ..
                    }) => tokio::time::sleep(Duration::from_millis(10)).await,
                    Err(error) => panic!("persistent test kernel should boot: {error}"),
                }
            }
        })
        .await
        .expect("timed out waiting for previous kernel to release durable state lock");
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ));
        let runtime = Arc::new(
            KernelTransportRuntime::new_with_persistent_event_ids(
                router.transport_health_store(),
                counter_path.to_path_buf(),
            )
            .unwrap(),
        );
        let admission = InboundRequestAdmission::new(CONNECTION_INBOUND_REQUEST_LIMIT);
        (runtime, router, admission)
    }

    fn compacted_receipt(response: &Value) -> Value {
        let mut expected = response.clone();
        crate::runtime::kernel_gateway::write_receipt::compact(&mut expected);
        expected
    }

    #[tokio::test]
    async fn row3296_external_agent_all_mutating_kinds_run_once_conflict_and_survive_restart() {
        let root = crate::test_support::TestTempDir::new("row3296-all-kinds");
        let worktree = root.path().join("worktree");
        let other_worktree = root.path().join("worktree-other");
        std::fs::create_dir(&worktree).unwrap();
        std::fs::create_dir(&other_worktree).unwrap();
        let event_counter_path = root.path().join("transport/event-counter.json");
        let external_ledger_path = root
            .path()
            .join("transport/external-agent-command-ledger.jsonl");
        let mut base_config = crate::DaemonConfig::for_tests();
        base_config.user_config_path = root.path().join("private/config.toml");

        let (runtime, router, admission) =
            boot_persistent_unix_kernel(&base_config, &event_counter_path).await;
        let (_guard, _fault, holder, cli_1, cli_2, other_holder) =
            spawn_external_agent_process_tree();
        let grant_a = "grant-row3296-alpha";
        router
            .runtime_state()
            .insert_access_grant_with_id_held_by_for_test(grant_a, holder.clone(), "local");
        assert_ne!(cli_1.pid, cli_2.pid);

        // 1. Rooms: CreateSession across two distinct CLI subprocesses under the same grant.
        let create_req = serde_json::json!({
            "CreateSession": {
                "workspace_id": worktree.to_string_lossy(),
                "worktree_id": worktree.to_string_lossy()
            }
        });
        let created_1 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-room-1",
            create_req.clone(),
        )
        .await;
        assert!(created_1["error"].is_null(), "{created_1}");
        let created_2 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-room-1",
            create_req.clone(),
        )
        .await;
        let session_id = created_1["response"]["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            created_2["response"],
            compacted_receipt(&created_1["response"]),
            "repeat from second CLI subprocess must return compacted first CreateSession receipt"
        );
        assert_eq!(
            created_2["response"]["SessionCreated"]["session_id"], session_id,
            "compacted CreateSession receipt must keep session_id"
        );
        assert!(
            created_2["response"]["SessionCreated"]["session"].is_null(),
            "compacted CreateSession receipt must drop full session snapshot"
        );
        let sessions = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "list-rooms-1",
            serde_json::json!({"ListSessions": null}),
        )
        .await;
        assert_eq!(
            sessions["response"]["SessionsListed"]["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "CreateSession must have executed once"
        );

        // Different content under the same command_id is refused with a plain sentence.
        let conflict = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-room-1",
            serde_json::json!({
                "CreateSession": {
                    "workspace_id": other_worktree.to_string_lossy(),
                    "worktree_id": other_worktree.to_string_lossy()
                }
            }),
        )
        .await;
        assert_eq!(
            conflict["error"]["code"], "duplicate_command_conflict",
            "{conflict}"
        );
        assert_eq!(conflict["error"]["retryable"], false);
        let conflict_msg = conflict["error"]["message"].as_str().unwrap();
        assert!(
            conflict_msg.contains("cmd-room-1")
                && conflict_msg.contains("retry with a fresh unique command_id"),
            "unexpected conflict sentence: {conflict_msg}"
        );

        // 2. New agents: SpawnAgent across two distinct CLI subprocesses under the same grant.
        let spawn_req = serde_json::json!({
            "SpawnAgent": {
                "session_id": session_id,
                "provider": "dev-stub",
                "alias": "worker-1",
                "model": null,
                "effort": null,
                "worktree_id": null
            }
        });
        let spawn_1 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-agent-1",
            spawn_req.clone(),
        )
        .await;
        assert!(spawn_1["error"].is_null(), "{spawn_1}");
        let spawn_2 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-agent-1",
            spawn_req.clone(),
        )
        .await;
        assert_eq!(spawn_1["response"], spawn_2["response"]);
        let agent_id = spawn_1["response"]["AgentSpawned"]["agent"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let listed_agents = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "list-agents-1",
            serde_json::json!({"ListAgents": {"session_id": session_id}}),
        )
        .await;
        let worker_count = listed_agents["response"]["AgentsListed"]["agents"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|agent| agent["alias"] == "worker-1")
            .count();
        assert_eq!(worker_count, 1, "SpawnAgent must have executed once");

        // 3. Messages: SubmitPrompt and SteerActivePrompt across two CLI subprocesses.
        let attached = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-attach-1",
            serde_json::json!({
                "AttachToSession": {
                    "session_id": session_id,
                    "client_id": "cli-ext",
                    "capability_level": "FullTerminal"
                }
            }),
        )
        .await;
        assert!(attached["error"].is_null(), "{attached}");
        let attachment_id = attached["response"]["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let prompt_req = serde_json::json!({
            "SubmitPrompt": {
                "session_id": session_id,
                "attachment_id": attachment_id,
                "target_agent_id": agent_id,
                "prompt": "hello once",
                "attachments": []
            }
        });
        let prompt_1 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-msg-1",
            prompt_req.clone(),
        )
        .await;
        assert!(prompt_1["error"].is_null(), "{prompt_1}");
        let prompt_2 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-msg-1",
            prompt_req,
        )
        .await;
        assert_eq!(
            prompt_2["response"],
            compacted_receipt(&prompt_1["response"]),
            "SubmitPrompt repeat must replay the compacted first receipt"
        );
        let prompt_conflict = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-msg-1",
            serde_json::json!({
                "SubmitPrompt": {
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "target_agent_id": agent_id,
                    "prompt": "different text",
                    "attachments": []
                }
            }),
        )
        .await;
        assert_eq!(
            prompt_conflict["error"]["code"],
            "duplicate_command_conflict"
        );

        let steer_req = serde_json::json!({
            "SteerActivePrompt": {
                "session_id": session_id,
                "attachment_id": attachment_id,
                "target_agent_id": agent_id,
                "expected_active_prompt_id": "",
                "require_exact_turn": false,
                "prompt": "steer once",
                "attachments": []
            }
        });
        let steer_1 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-steer-1",
            steer_req.clone(),
        )
        .await;
        let steer_2 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-steer-1",
            steer_req,
        )
        .await;
        assert_eq!(
            (
                compacted_receipt(&steer_1["response"]),
                steer_1["error"].clone()
            ),
            (steer_2["response"].clone(), steer_2["error"].clone()),
            "SteerActivePrompt repeat must replay the compacted first outcome"
        );

        // 4. Commands: RunCommand(ExecOpen) and RunCommand(JobRun) across two CLI subprocesses.
        let exec_req = serde_json::json!({
            "RunCommand": {
                "target": {"kind": "kernel"},
                "operation": {
                    "operation": "exec_open",
                    "command": ["true"],
                    "directory": worktree.to_string_lossy()
                }
            }
        });
        let exec_1 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-exec-1",
            exec_req.clone(),
        )
        .await;
        assert!(exec_1["error"].is_null(), "{exec_1}");
        let exec_2 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-exec-1",
            exec_req,
        )
        .await;
        assert_eq!(exec_1["response"], exec_2["response"]);

        let job_req = serde_json::json!({
            "RunCommand": {
                "target": {"kind": "kernel"},
                "operation": {
                    "operation": "job_run",
                    "command": ["true"],
                    "directory": worktree.to_string_lossy()
                }
            }
        });
        let job_1 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-job-1",
            job_req.clone(),
        )
        .await;
        assert!(job_1["error"].is_null(), "{job_1}");
        let job_2 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-job-1",
            job_req,
        )
        .await;
        assert_eq!(job_1["response"], job_2["response"]);

        // 5. Isolation: a different external agent (different grant) using the SAME command_id
        // gets its own execution and never receives Agent A's answer.
        router
            .runtime_state()
            .insert_access_grant_with_id_held_by_for_test(
                "grant-row3296-beta",
                other_holder.clone(),
                "local",
            );
        let beta_room = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            other_holder,
            "cmd-room-1",
            create_req.clone(),
        )
        .await;
        assert!(beta_room["error"].is_null(), "{beta_room}");
        assert_ne!(
            beta_room["response"]["SessionCreated"]["session"]["id"],
            created_1["response"]["SessionCreated"]["session"]["id"],
            "another outside agent must never receive Agent A's answer"
        );

        // 6. Restart + aged receipt below capacity: age ledger entries to 23h59m ago,
        // restart kernel with restored grant_id, and confirm repeat replays without running again.
        router.runtime_state().shutdown_cleanup().await.unwrap();
        drop(runtime);
        drop(router);

        let nearly_24h_ago =
            crate::session::unix_epoch_ms().saturating_sub((24 * 60 * 60 - 60) * 1_000);
        let raw = std::fs::read_to_string(&external_ledger_path).unwrap();
        assert!(
            !raw.is_empty(),
            "external-agent-command-ledger.jsonl must persist receipts"
        );
        let aged: String = raw
            .lines()
            .map(|line| {
                let mut value: Value = serde_json::from_str(line).unwrap();
                value["completed_at_ms"] = serde_json::json!(nearly_24h_ago);
                value["result"]["completed_at_ms"] = serde_json::json!(nearly_24h_ago);
                serde_json::to_string(&value).unwrap() + "\n"
            })
            .collect();
        std::fs::write(&external_ledger_path, aged).unwrap();

        let mut restarted_config = crate::DaemonConfig::for_tests();
        restarted_config.user_config_path = root.path().join("private/config.toml");
        let (restarted_runtime, restarted_router, restarted_admission) =
            boot_persistent_unix_kernel(&restarted_config, &event_counter_path).await;
        restarted_router
            .runtime_state()
            .insert_access_grant_with_id_held_by_for_test(grant_a, holder, "local");
        let replayed_after_restart = send_unix_request_as_peer(
            Arc::clone(&restarted_runtime),
            Arc::clone(&restarted_router),
            restarted_admission,
            cli_2,
            "cmd-room-1",
            create_req,
        )
        .await;
        assert_eq!(
            replayed_after_restart["response"],
            compacted_receipt(&created_1["response"]),
            "after restart within 24h, same grant + same command_id must return the compacted first receipt"
        );
        restarted_router
            .runtime_state()
            .shutdown_cleanup()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn row3296_in_flight_repeat_waits_and_respects_revocation_and_narrowing() {
        let root = crate::test_support::TestTempDir::new("row3296-wait-narrow");
        let worktree = root.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        let mut config = crate::DaemonConfig::for_tests();
        config.user_config_path = root.path().join("private/config.toml");
        config.publication_control_state_root = Some(root.path().join("control"));
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ));
        let runtime = Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
        let admission = InboundRequestAdmission::new(CONNECTION_INBOUND_REQUEST_LIMIT);

        let (_guard, _fault, holder, cli_1, cli_2, _other_holder) =
            spawn_external_agent_process_tree();
        let grant_id = router
            .runtime_state()
            .insert_access_grant_held_by_for_test(holder.clone(), "local");

        // 1. In-flight repeat waits for the first answer and does not start a second run.
        let create_req = serde_json::json!({
            "CreateSession": {
                "workspace_id": worktree.to_string_lossy(),
                "worktree_id": worktree.to_string_lossy()
            }
        });
        let (entered, release) = runtime
            .external_agent_ledger
            .pause_next_dispatch_for_test()
            .await;
        let first_task = tokio::spawn(send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-inflight-1",
            create_req.clone(),
        ));
        tokio::time::timeout(Duration::from_secs(5), entered)
            .await
            .expect("first dispatch entered")
            .unwrap();
        let second_task = tokio::spawn(send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-inflight-1",
            create_req.clone(),
        ));
        // Give the waiter a moment to attach to the Pending reservation before releasing.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !second_task.is_finished(),
            "in-flight repeat must wait instead of running early"
        );
        release.send(()).unwrap();
        let (first_reply, second_reply) = tokio::join!(first_task, second_task);
        let first_reply = first_reply.unwrap();
        let second_reply = second_reply.unwrap();
        assert!(first_reply["error"].is_null(), "{first_reply}");
        assert!(second_reply["error"].is_null(), "{second_reply}");
        assert_eq!(
            second_reply["response"],
            compacted_receipt(&first_reply["response"])
        );
        let listed = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "list-after-inflight",
            serde_json::json!({"ListSessions": null}),
        )
        .await;
        assert_eq!(
            listed["response"]["SessionsListed"]["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // 2. Grant revoked while repeat is waiting in flight: waiter gets refusal, never old answer.
        let (entered, release) = runtime
            .external_agent_ledger
            .pause_next_dispatch_for_test()
            .await;
        let first_task = tokio::spawn(send_unix_request_as_peer_or_close(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-inflight-revoke",
            create_req.clone(),
        ));
        tokio::time::timeout(Duration::from_secs(5), entered)
            .await
            .expect("first dispatch entered")
            .unwrap();
        let waiter_task = tokio::spawn(send_unix_request_as_peer_or_close(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-inflight-revoke",
            create_req,
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        router
            .runtime_state()
            .revoke_kernel_access(Some("local"), Some(&grant_id), "explicit_revoke")
            .unwrap();
        release.send(()).unwrap();
        let _ = first_task.await.unwrap();
        if let Some(waiter_reply) = waiter_task.await.unwrap() {
            assert_eq!(
                waiter_reply["error"]["code"], "kernel_access_ended",
                "waiter whose grant was revoked in flight must not receive cached answer: {waiter_reply}"
            );
            assert!(waiter_reply["response"].is_null());
        }

        // 3. Access narrowed (Room membership removed while grant stays live):
        // both a completed replay AND an in-flight waiter must be refused with session_access_denied.
        let guest_grant = router
            .runtime_state()
            .insert_access_grant_held_by_for_test(holder, "guest-member");
        let room_id = first_reply["response"]["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut session = router
            .runtime_state()
            .get_session_for_test(&room_id)
            .unwrap();
        session.add_member(
            "guest-member",
            Some("local".into()),
            crate::session::CollaborationLevel::Full,
        );
        router.replace_session_for_test(session.clone());
        let spawn_req = serde_json::json!({
            "SpawnAgent": {
                "session_id": room_id,
                "provider": "dev-stub",
                "alias": "narrowed-agent",
                "model": null,
                "effort": null,
                "worktree_id": null
            }
        });
        let first_spawn = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-narrow-completed",
            spawn_req.clone(),
        )
        .await;
        assert!(first_spawn["error"].is_null(), "{first_spawn}");

        // Narrow Room membership while `guest_grant` remains live.
        let narrowed = crate::session::RuntimeSession::new(
            &room_id,
            crate::session::ProjectId::new(session.project_id()).unwrap(),
            None,
            worktree.to_string_lossy().as_ref(),
            worktree.to_string_lossy().as_ref(),
            "machine",
            "kernel",
        );
        router.replace_session_for_test(narrowed);
        let narrowed_replay = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_2.clone(),
            "cmd-narrow-completed",
            spawn_req.clone(),
        )
        .await;
        assert_eq!(
            narrowed_replay["error"]["code"], "kernel_request_failed",
            "narrowed grant must not receive cached answer after losing Room access: {narrowed_replay}"
        );
        assert!(
            narrowed_replay["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("is not a member of session"),
            "expected session membership refusal: {narrowed_replay}"
        );
        assert!(narrowed_replay["response"].is_null());

        // Restore membership, start an in-flight spawn, narrow while waiting, and verify waiter is refused.
        router.replace_session_for_test(session.clone());
        let (entered, release) = runtime
            .external_agent_ledger
            .pause_next_dispatch_for_test()
            .await;
        let first_task = tokio::spawn(send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1,
            "cmd-narrow-inflight",
            spawn_req.clone(),
        ));
        tokio::time::timeout(Duration::from_secs(5), entered)
            .await
            .expect("in-flight spawn entered")
            .unwrap();
        let waiter_task = tokio::spawn(send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission,
            cli_2,
            "cmd-narrow-inflight",
            spawn_req,
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let narrowed_again = crate::session::RuntimeSession::new(
            &room_id,
            crate::session::ProjectId::new(session.project_id()).unwrap(),
            None,
            worktree.to_string_lossy().as_ref(),
            worktree.to_string_lossy().as_ref(),
            "machine",
            "kernel",
        );
        router.replace_session_for_test(narrowed_again);
        release.send(()).unwrap();
        let _ = first_task.await.unwrap();
        let waiter_narrowed = waiter_task.await.unwrap();
        assert_eq!(
            waiter_narrowed["error"]["code"], "kernel_request_failed",
            "waiter whose Room access was narrowed in flight must not receive cached answer: {waiter_narrowed}"
        );
        assert!(
            waiter_narrowed["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("is not a member of session"),
            "expected session membership refusal: {waiter_narrowed}"
        );
        assert!(waiter_narrowed["response"].is_null());
        router
            .runtime_state()
            .revoke_kernel_access(Some("guest-member"), Some(&guest_grant), "cleanup")
            .unwrap();
    }

    #[tokio::test]
    async fn row3296_own_machine_stop_between_start_and_answer_fences_repeat_as_outcome_unknown() {
        let root = crate::test_support::TestTempDir::new("row3296-stop-midflight");
        let worktree = root.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        let event_counter_path = root.path().join("transport/event-counter.json");
        let mut base_config = crate::DaemonConfig::for_tests();
        base_config.user_config_path = root.path().join("private/config.toml");

        let (runtime, router, admission) =
            boot_persistent_unix_kernel(&base_config, &event_counter_path).await;
        let (_guard, _fault, holder, cli_1, cli_2, _other_holder) =
            spawn_external_agent_process_tree();
        let grant_id = "grant-row3296-midflight";
        router
            .runtime_state()
            .insert_access_grant_with_id_held_by_for_test(grant_id, holder.clone(), "local");

        let create_req = serde_json::json!({
            "CreateSession": {
                "workspace_id": worktree.to_string_lossy(),
                "worktree_id": worktree.to_string_lossy()
            }
        });
        let (entered, release) = runtime
            .external_agent_ledger
            .pause_next_settlement_for_test()
            .await;
        let first_task = tokio::spawn(send_unix_request_as_peer_or_close(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission,
            cli_1,
            "cmd-stop-midflight",
            create_req.clone(),
        ));
        tokio::time::timeout(Duration::from_secs(5), entered)
            .await
            .expect("first CreateSession finished effect before settlement")
            .unwrap();
        // Kernel stops between effect and settlement: abort before settlement without writing
        // a completed receipt, let the request unwind so durable state can shut down cleanly,
        // and restart the kernel with the restored grant.
        let _ = release.send(false);
        let _ = tokio::time::timeout(Duration::from_secs(5), first_task)
            .await
            .expect("interrupted first request should unwind");
        router.runtime_state().shutdown_cleanup().await.unwrap();
        drop(runtime);
        drop(router);

        let (restarted_runtime, restarted_router, restarted_admission) =
            boot_persistent_unix_kernel(&base_config, &event_counter_path).await;
        restarted_router
            .runtime_state()
            .insert_access_grant_with_id_held_by_for_test(grant_id, holder, "local");
        let repeat = send_unix_request_as_peer(
            Arc::clone(&restarted_runtime),
            Arc::clone(&restarted_router),
            restarted_admission.clone(),
            cli_2.clone(),
            "cmd-stop-midflight",
            create_req,
        )
        .await;
        assert!(repeat["response"].is_null(), "{repeat}");
        assert_eq!(
            repeat["error"]["code"], "kernel_outcome_unknown",
            "{repeat}"
        );
        assert_eq!(repeat["error"]["retryable"], false, "{repeat}");
        assert!(
            repeat["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("may or may not have run"),
            "expected outcome-unknown guidance: {repeat}"
        );
        let listed = send_unix_request_as_peer(
            Arc::clone(&restarted_runtime),
            Arc::clone(&restarted_router),
            restarted_admission,
            cli_2,
            "cmd-list-after-stop",
            serde_json::json!({"ListSessions": null}),
        )
        .await;
        assert_eq!(
            listed["response"]["SessionsListed"]["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "stopping mid-flight and repeating must leave exactly one Room: {listed}"
        );
        restarted_router
            .runtime_state()
            .shutdown_cleanup()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn row3296_room_agent_tools_replay_survives_gone_attachment_for_submit_prompt_and_detach()
    {
        let root = crate::test_support::TestTempDir::new("row3296-gone-attachment");
        let worktree = root.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        let event_counter_path = root.path().join("transport/event-counter.json");
        let mut base_config = crate::DaemonConfig::for_tests();
        base_config.user_config_path = root.path().join("private/config.toml");
        base_config.room_agent_tools = true;

        let (runtime, router, admission) =
            boot_persistent_unix_kernel(&base_config, &event_counter_path).await;
        let (_guard, _fault, holder, cli_1, cli_2, _other_holder) =
            spawn_external_agent_process_tree();
        let grant_id = "grant-row3296-room-tools";
        router
            .runtime_state()
            .insert_access_grant_with_id_held_by_for_test(grant_id, holder.clone(), "local");

        let created = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-room-rat",
            serde_json::json!({
                "CreateSession": {
                    "workspace_id": worktree.to_string_lossy(),
                    "worktree_id": worktree.to_string_lossy()
                }
            }),
        )
        .await;
        assert!(created["error"].is_null(), "{created}");
        let session_id = created["response"]["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let spawned = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-spawn-rat",
            serde_json::json!({
                "SpawnAgent": {
                    "session_id": session_id,
                    "provider": "dev-stub",
                    "alias": "rat-agent",
                    "model": null,
                    "effort": null,
                    "worktree_id": null
                }
            }),
        )
        .await;
        assert!(spawned["error"].is_null(), "{spawned}");
        let agent_id = spawned["response"]["AgentSpawned"]["agent"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let attached = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-attach-rat-1",
            serde_json::json!({
                "AttachToSession": {
                    "session_id": session_id,
                    "client_id": "cli-rat",
                    "capability_level": "FullTerminal"
                }
            }),
        )
        .await;
        assert!(attached["error"].is_null(), "{attached}");
        let attachment_id = attached["response"]["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let prompt_req = serde_json::json!({
            "SubmitPrompt": {
                "session_id": session_id,
                "attachment_id": attachment_id,
                "target_agent_id": agent_id,
                "prompt": "survive restart with room_agent_tools",
                "attachments": []
            }
        });
        let prompt_1 = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-prompt-rat",
            prompt_req.clone(),
        )
        .await;
        assert!(prompt_1["error"].is_null(), "{prompt_1}");

        // Restart kernel (all ephemeral attachments are gone), restore grant, repeat SubmitPrompt.
        router.runtime_state().shutdown_cleanup().await.unwrap();
        drop(runtime);
        drop(router);

        let (restarted_runtime, restarted_router, restarted_admission) =
            boot_persistent_unix_kernel(&base_config, &event_counter_path).await;
        restarted_router
            .runtime_state()
            .insert_access_grant_with_id_held_by_for_test(grant_id, holder, "local");
        let prompt_replayed = send_unix_request_as_peer(
            Arc::clone(&restarted_runtime),
            Arc::clone(&restarted_router),
            restarted_admission.clone(),
            cli_2.clone(),
            "cmd-prompt-rat",
            prompt_req,
        )
        .await;
        assert!(
            prompt_replayed["error"].is_null(),
            "SubmitPrompt replay after restart must not fail with attachment_not_found: {prompt_replayed}"
        );
        assert_eq!(
            prompt_replayed["response"],
            compacted_receipt(&prompt_1["response"]),
            "SubmitPrompt replay must return compacted receipt: {prompt_replayed}"
        );
        assert_eq!(
            prompt_replayed["response"]["PromptSubmitted"]["session_id"], session_id,
            "SubmitPrompt replay receipt must keep session_id: {prompt_replayed}"
        );

        // DetachFromSession twice with the same command_id: attachment is gone on the second call,
        // so the repeat must replay the first SessionDetached receipt.
        let attached_2 = send_unix_request_as_peer(
            Arc::clone(&restarted_runtime),
            Arc::clone(&restarted_router),
            restarted_admission.clone(),
            cli_1.clone(),
            "cmd-attach-rat-2",
            serde_json::json!({
                "AttachToSession": {
                    "session_id": session_id,
                    "client_id": "cli-rat-2",
                    "capability_level": "FullTerminal"
                }
            }),
        )
        .await;
        assert!(attached_2["error"].is_null(), "{attached_2}");
        let attachment_id_2 = attached_2["response"]["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let detach_req = serde_json::json!({
            "DetachFromSession": {
                "attachment_id": attachment_id_2
            }
        });
        let detach_1 = send_unix_request_as_peer(
            Arc::clone(&restarted_runtime),
            Arc::clone(&restarted_router),
            restarted_admission.clone(),
            cli_1,
            "cmd-detach-rat",
            detach_req.clone(),
        )
        .await;
        assert!(detach_1["error"].is_null(), "{detach_1}");
        let detach_2 = send_unix_request_as_peer(
            Arc::clone(&restarted_runtime),
            Arc::clone(&restarted_router),
            restarted_admission,
            cli_2,
            "cmd-detach-rat",
            detach_req,
        )
        .await;
        assert!(
            detach_2["error"].is_null(),
            "DetachFromSession replay must not fail with attachment_not_found: {detach_2}"
        );
        assert_eq!(detach_2["response"], detach_1["response"]);
        restarted_router
            .runtime_state()
            .shutdown_cleanup()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn row3296_external_agent_without_command_id_never_collides_across_processes() {
        let root = crate::test_support::TestTempDir::new("row3296-no-cmd-id");
        let worktree = root.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        let mut config = crate::DaemonConfig::for_tests();
        config.user_config_path = root.path().join("private/config.toml");
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ));
        let runtime = Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
        let admission = InboundRequestAdmission::new(CONNECTION_INBOUND_REQUEST_LIMIT);
        let (_guard, _fault, holder, cli_1, cli_2, _other_holder) =
            spawn_external_agent_process_tree();
        router
            .runtime_state()
            .insert_access_grant_held_by_for_test(holder, "local");

        let frame = serde_json::json!({
            "type": "request",
            "request_id": "1",
            "request": {
                "CreateSession": {
                    "workspace_id": worktree.to_string_lossy(),
                    "worktree_id": worktree.to_string_lossy()
                }
            }
        });
        let first = send_unix_frame_as_peer_or_close(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1,
            frame.clone(),
        )
        .await
        .expect("first response");
        assert!(first["error"].is_null(), "{first}");
        let second = send_unix_frame_as_peer_or_close(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission,
            cli_2,
            frame,
        )
        .await
        .expect("second response");
        assert!(second["error"].is_null(), "{second}");
        assert_ne!(
            first["response"]["SessionCreated"]["session"]["id"],
            second["response"]["SessionCreated"]["session"]["id"],
            "requests without an explicit command_id must not collide across processes"
        );
    }

    #[tokio::test]
    async fn row3296_concurrent_duplicate_steer_queued_prompt_never_deadlocks_send_order() {
        let root = crate::test_support::TestTempDir::new("row3296-steer-send-order");
        let worktree = root.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        let mut config = crate::DaemonConfig::for_tests();
        config.user_config_path = root.path().join("private/config.toml");
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ));
        let runtime = Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
        let admission = InboundRequestAdmission::new(CONNECTION_INBOUND_REQUEST_LIMIT);
        let (_guard, _fault, holder, cli_1, _cli_2, _other_holder) =
            spawn_external_agent_process_tree();
        router
            .runtime_state()
            .insert_access_grant_held_by_for_test(holder, "local");

        let created = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-steer-create",
            serde_json::json!({
                "CreateSession": {
                    "workspace_id": worktree.to_string_lossy(),
                    "worktree_id": worktree.to_string_lossy()
                }
            }),
        )
        .await;
        assert!(created["error"].is_null(), "{created}");
        let session_id = created["response"]["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let agent_id = created["response"]["SessionCreated"]["agent"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let attached = send_unix_request_as_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission.clone(),
            cli_1.clone(),
            "cmd-steer-attach",
            serde_json::json!({
                "AttachToSession": {
                    "session_id": session_id,
                    "client_id": "cli-steer",
                    "capability_level": "FullTerminal"
                }
            }),
        )
        .await;
        assert!(attached["error"].is_null(), "{attached}");
        let attachment_id = attached["response"]["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let server_task = tokio::spawn(serve_connection_with_peer(
            Arc::clone(&runtime),
            Arc::clone(&router),
            admission,
            server,
            Ok(cli_1),
        ));
        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::client_async("ws://localhost/", client),
        )
        .await
        .expect("handshake should not hang")
        .expect("handshake should succeed");

        let steer_body = serde_json::json!({
            "SteerQueuedPrompt": {
                "session_id": session_id,
                "attachment_id": attachment_id,
                "prompt_id": "missing-prompt-id",
                "target_agent_id": agent_id
            }
        });
        for (request_id, command_id) in [
            ("req-dup-1", "cmd-steer-dup"),
            ("req-dup-2", "cmd-steer-dup"),
            ("req-next", "cmd-steer-next"),
        ] {
            let frame = serde_json::json!({
                "type": "request",
                "request_id": request_id,
                "command_id": command_id,
                "request": steer_body
            });
            socket
                .send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        let mut replies = std::collections::BTreeMap::new();
        for _ in 0..3 {
            let reply = tokio::time::timeout(
                Duration::from_secs(5),
                read_json_response_or_close(&mut socket),
            )
            .await
            .expect("concurrent duplicate SteerQueuedPrompt must not deadlock send_order")
            .expect("expected json response");
            let id = reply["request_id"].as_str().unwrap().to_owned();
            replies.insert(id, reply);
        }
        assert_eq!(replies.len(), 3, "{replies:?}");
        assert!(replies.contains_key("req-dup-1"));
        assert!(replies.contains_key("req-dup-2"));
        assert!(replies.contains_key("req-next"));

        let _ = socket.close(None).await;
        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task should exit promptly after close")
            .unwrap();
        router.runtime_state().shutdown_cleanup().await.unwrap();
    }
}
