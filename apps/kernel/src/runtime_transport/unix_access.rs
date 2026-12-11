//! OS admission and grant checks for the Unix websocket transport.
use super::*;
use crate::runtime::command::KernelCaller;
use crate::runtime::kernel_access::{process::ProcessIdentity, Refusal};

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
        bound_grant,
        ..
    } = *connection;

    let runtime_state = router.runtime_state();
    // Status reads only the caller's own chain, so every local peer may ask, covered or not.
    if let KernelIncomingFrame::Request {
        request_id,
        request: crate::local::LocalDaemonRequest::GetKernelAccessStatus(request),
        kernel: None,
        ..
    } = frame
    {
        let (response, error) = match runtime_state.kernel_access_status(peer, request.holder_pid) {
            Ok(status) => (
                Some(
                    serde_json::to_value(crate::local::LocalDaemonResponse::KernelAccessStatus {
                        status,
                    })
                    .unwrap(),
                ),
                None,
            ),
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
                    != KernelSubscriptionScope::RoomList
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
            let covered =
                runtime_state.cover_kernel_access_process(peer, binding.as_deref(), request);
            if let Ok((grant_id, _)) = &covered {
                binding.get_or_insert_with(|| grant_id.clone());
            }
            covered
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
    // Row 405: the owner's agent, from its own shell, has the owner's authority here and,
    // with --kernel, on the owner's other kernels. Only payments and secrets are refused.
    let reach_prefix = crate::runtime::state::reach::REACH_PREFIX;
    let reach = if bound
        .as_deref()
        .is_none_or(|id| id.starts_with(reach_prefix))
    {
        runtime_state
            .reach_for_peer(peer)
            .ok()
            .filter(|reach| bound.as_ref().is_none_or(|id| id == &reach.id))
    } else {
        None
    };
    if let Some(reach) = reach {
        let verdict = match frame {
            KernelIncomingFrame::Request {
                request: crate::local::LocalDaemonRequest::RequestKernelAccess(_),
                kernel: None,
                ..
            } => Err(Refusal::AlreadyGranted),
            KernelIncomingFrame::Request {
                kernel: Some(_),
                request,
                ..
            } => runtime_state
                .authorize_gateway_request(&reach.id, request)
                .map_err(|error| Refusal::of(&error)),
            KernelIncomingFrame::Request { request, .. } => runtime_state
                .authorize_reach_request(&reach.id, request)
                .map_err(|error| Refusal::of(&error)),
            KernelIncomingFrame::Subscribe {
                kernel: Some(_), ..
            }
            | KernelIncomingFrame::Unsubscribe { .. } => Ok(()),
            // Any of the owner's sessions, through an attachment of the owner's own.
            KernelIncomingFrame::Subscribe {
                session_id,
                attachment_id,
                ..
            } => (runtime_state
                .attachment_owner_user_id(attachment_id)
                .await
                .is_ok_and(|owner| {
                    runtime_state.acts_for_owner(session_id, &reach.owner_user_id, &owner)
                })
                && runtime_state
                    .attachment_session_id(attachment_id)
                    .await
                    .is_ok_and(|attached| attached == *session_id))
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
        let covered = match runtime_state.access_grants_for(peer) {
            Ok(grants) => !grants.is_empty(),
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
        if bound.is_some() || covered {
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
                submit_without_waiting(&runtime_state, &peer, &request).await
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
    let (grant, verdict) = {
        let mut binding = bound_grant.lock().expect("bound grant poisoned");
        let candidates = runtime_state.access_grants_for(peer);
        let grant = candidates.as_ref().ok().and_then(|candidates| {
            candidates
                .iter()
                .find(|grant| {
                    binding
                        .as_ref()
                        .is_none_or(|id| id == &grant.summary.grant_id)
                })
                .cloned()
        });
        let verdict = match &grant {
            None if candidates.is_err() => Err(Refusal::Unconfirmed),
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
                } => (kernel_subscription_scope(subscription_scope.as_deref())
                    == KernelSubscriptionScope::RoomList
                    || router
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
        Some(refusal) => refusal.transport_error(),
        None => map_kernel_error(error),
    }
}

/// `--no-wait`: the kernel records the request, raises the popup and answers at once. The
/// owner's decision binds to the holder, so the requester may exit (and a sandbox may tear
/// down its namespace) before it; status reports the outcome by holder identity.
async fn submit_without_waiting(
    runtime_state: &crate::runtime::state::KernelRuntimeState,
    peer: &ProcessIdentity,
    request: &crate::local::RequestKernelAccessRequest,
) -> Result<
    crate::local::LocalDaemonResponse,
    crate::transport::kernel_protocol::KernelTransportError,
> {
    use crate::local::KernelAccessHolderState;
    use crate::runtime::state::AccessSubmission;
    let status = |state: &crate::runtime::state::KernelRuntimeState| {
        state
            .kernel_access_status(peer, request.holder_pid)
            .map(|status| crate::local::LocalDaemonResponse::KernelAccessStatus { status })
            .map_err(|e| access_transport_error(&e))
    };
    // Asking again while the owner decides is the same request.
    let current = runtime_state
        .kernel_access_status(peer, request.holder_pid)
        .map_err(|e| access_transport_error(&e))?;
    if matches!(
        current.state,
        KernelAccessHolderState::Pending | KernelAccessHolderState::Granted
    ) {
        return Ok(crate::local::LocalDaemonResponse::KernelAccessStatus { status: current });
    }
    match runtime_state
        .submit_kernel_access(peer, request)
        .map_err(|e| access_transport_error(&e))?
    {
        AccessSubmission::Granted(_) => status(runtime_state),
        AccessSubmission::Pending(pending) => {
            let opened = runtime_state
                .open_kernel_access_decision(&pending)
                .await
                .map_err(|e| access_transport_error(&e))?;
            let answer = status(runtime_state);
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
    let _ = try_send_outgoing_frame(
        outgoing_tx,
        close_tx,
        close_requested,
        &runtime.transport_health,
        KernelOutgoingFrame::Response {
            kernel: None,
            request_id,
            response: Box::new(None),
            error: Some(refusal.transport_error_for(peer.pid)),
        },
        None,
        None,
    );
}

pub(super) fn delivery_live(
    runtime: &crate::runtime::state::KernelRuntimeState,
    peer: Option<&crate::runtime::kernel_access::process::ProcessIdentity>,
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
                        runtime.reach_peer_live(id, peer)
                    } else {
                        runtime.access_grant_live(id, peer)
                    }
                })
    })
}

pub(super) async fn serve_connection(
    runtime: Arc<KernelTransportRuntime>,
    router: Arc<CommandRouter>,
    admission: InboundRequestAdmission,
    stream: tokio::net::UnixStream,
) {
    let Ok(peer) = crate::runtime::kernel_access::process::peer(&stream) else {
        return;
    };
    let socket = tokio::time::timeout(
        Duration::from_secs(10),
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
                Ok(response)
            },
        ),
    )
    .await;
    if let Ok(Ok(socket)) = socket {
        let _ = serve_kernel_socket(
            runtime,
            router,
            admission,
            socket,
            KernelConnectionClass::Unauthenticated,
            Some(peer),
            None,
            true,
        )
        .await;
    }
}

/// Stable across reconnects, and separate for each OS peer and admitted grant.
pub(super) fn command_cache_id(peer: &ProcessIdentity, command: &KernelCommand) -> String {
    serde_json::json!([
        "unix-peer-command",
        [
            peer.pid,
            peer.uid,
            peer.start,
            peer.version,
            peer.executable
        ],
        command.caller.caller_id,
        command.command_id,
    ])
    .to_string()
}

/// What a grant holder asks of the kernel gateway.
pub(super) enum GatewayRoute {
    List,
    Forward {
        kernel: String,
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
                event: Box::new(event),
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
            GatewayRoute::Forward { kernel, .. } => Some(kernel.clone()),
            GatewayRoute::List => None,
        };
        let outcome = match route {
            GatewayRoute::Forward { kernel, request } => {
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
        let state = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            32,
        )
        .runtime_state();
        (temp, state)
    }

    #[tokio::test]
    async fn no_wait_registers_card_before_returning_pending() {
        let (_temp, state) = test_runtime_state("no-wait-registers-card");
        let peer = parent_peer_identity();
        let request = crate::local::RequestKernelAccessRequest {
            reason: None,
            holder_pid: Some(peer.pid),
            term: Some(crate::local::KernelAccessTerm::Minutes(15)),
            no_wait: true,
        };
        let seq_before = state.person_inbox_change_sequence();
        let response = submit_without_waiting(&state, &peer, &request)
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
        let (_temp, state) = test_runtime_state("no-wait-surfaces-error");
        let peer = parent_peer_identity();
        let request = crate::local::RequestKernelAccessRequest {
            reason: None,
            holder_pid: Some(peer.pid),
            term: Some(crate::local::KernelAccessTerm::Minutes(15)),
            no_wait: true,
        };
        crate::runtime::state::force_open_access_decision_error_for_test(
            "simulated access card registration failure",
        );
        let err = submit_without_waiting(&state, &peer, &request)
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
}
