// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Owner-scoped native user-domain App views over shared request transport.
use super::{
    app_view_runtime::{origin_label, view_assets},
    tool_dispatch::app::view_agent::remote_assistant::RemoteCall,
    KernelRuntimeState,
};
use tokio::time::Instant;

use crate::{
    error::DaemonError,
    local::*,
    runtime::{
        app_views::AppViewBinding,
        client_app_view_confirm::Asker,
        command::{ForwardedAgent, KernelCommand},
    },
};

impl KernelRuntimeState {
    // MD-APP/MD-4: choose the lane before allocating its approval futures.
    pub fn execute_user_app_view_request<'a>(
        &'a self,
        command: &'a KernelCommand,
        request: &'a LocalDaemonRequest,
    ) -> futures_util::future::BoxFuture<'a, Option<Result<LocalDaemonResponse, DaemonError>>> {
        if !matches!(
            request,
            LocalDaemonRequest::ClientAppView(_)
                | LocalDaemonRequest::OpenUserAppView(_)
                | LocalDaemonRequest::ListUserAppViews(_)
                | LocalDaemonRequest::CloseUserAppView(_)
                | LocalDaemonRequest::GetUserAppViewFrontend(_)
                | LocalDaemonRequest::CallUserAppView(_)
                | LocalDaemonRequest::SubscribeUserAppViews(_)
                | LocalDaemonRequest::AppViewPrepareReady(_)
                | LocalDaemonRequest::GetAppViewOperation(_)
                | LocalDaemonRequest::AnswerUserDomainInteraction(_)
        ) {
            return Box::pin(async { None });
        }
        Box::pin(self.execute_user_app_view_request_selected(command, request))
    }

    pub async fn execute_user_app_view_request_selected(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Option<Result<LocalDaemonResponse, DaemonError>> {
        // This is a human frontend channel, never an agent/host escalation; an external agent
        // only answers the person's cards outside any Room, under its grant's checks.
        let for_person = matches!(request, LocalDaemonRequest::AnswerUserDomainInteraction(_))
            && (command.caller.connection_class
                == Some(crate::local::KernelConnectionClass::ExternalAgent)
                || self.is_owner_assistant(command)
                || self.acts_in_the_owners_place(command));
        if !command.is_terminal_caller()
            && !for_person
            && !(agent_app_view_request(request)
                && (self.acts_in_the_owners_place(command)
                    || self.is_owner_assistant(command)
                    || (matches!(request, LocalDaemonRequest::CallUserAppView(_))
                        && self.local_owner_assistant_caller(command).is_some())))
        {
            return Some(Err(DaemonError::UserDomainRefused {
                reason: crate::error::UserDomainRefusalReason::NotGranted,
            }));
        }
        let owner = match crate::runtime::app_control::owner(command) {
            Ok(owner) => owner,
            Err(AppRequestErrorCode::Unauthorized | AppRequestErrorCode::NotFound) => {
                return Some(Err(DaemonError::UserDomainRefused {
                    reason: crate::error::UserDomainRefusalReason::NotGranted,
                }))
            }
            Err(code) => return Some(Ok(crate::runtime::app_control::failed(code))),
        };
        Some(
            match Box::pin(self.user_app_view_request(&owner, command, request)).await {
                Ok(LocalDaemonResponse::AppRequestFailed {
                    code: AppRequestErrorCode::NotFound | AppRequestErrorCode::Unauthorized,
                }) => Err(DaemonError::UserDomainRefused {
                    reason: crate::error::UserDomainRefusalReason::NotGranted,
                }),
                result => result,
            },
        )
    }

    pub async fn user_app_view_request(
        &self,
        owner: &str,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let instances = self.app_control().user_views();
        let failed = crate::runtime::app_control::failed;
        let response = match request {
            LocalDaemonRequest::ClientAppView(request) => {
                if matches!(request, ClientAppViewRequest::FillVaultField { .. }) {
                    self.owner_client_user_id(command)?;
                    self.require_unlocked_vault()?;
                }
                let vault_config = self
                    .owned
                    .config_projection
                    .snapshot()
                    .user_config
                    .credential_vault;
                return Ok(
                    match self
                        .app_control()
                        .client_view_request_with_vault_config(
                            owner,
                            request.clone(),
                            &vault_config,
                        )
                        .await
                    {
                        Ok(response) => LocalDaemonResponse::ClientAppView(response),
                        Err(code) => failed(code),
                    },
                );
            }
            LocalDaemonRequest::OpenUserAppView(request) => {
                let lease = if self.acts_in_the_owners_place(command) {
                    crate::runtime::user_app_views::ASSISTANT_LEASE
                } else {
                    crate::runtime::user_app_views::CLIENT_LEASE
                };
                match self
                    .open_user_app_view_with_lease(
                        owner,
                        &request.installation_id,
                        request.host,
                        lease,
                    )
                    .await?
                {
                    Ok((view, frontend)) => {
                        Ok(LocalDaemonResponse::UserAppViewOpened { view, frontend })
                    }
                    Err(code) => return Ok(failed(code)),
                }
            }
            LocalDaemonRequest::ListUserAppViews(_) => {
                Ok(LocalDaemonResponse::UserAppViewsListed {
                    views: instances.list(owner),
                })
            }
            LocalDaemonRequest::CloseUserAppView(request) => {
                if instances.get(owner, &request.view_id).is_none() {
                    return Ok(failed(AppRequestErrorCode::NotFound));
                }
                self.close_user_app_view(owner, &request.view_id);
                Ok(LocalDaemonResponse::UserAppViewClosed {
                    view_id: request.view_id.clone(),
                })
            }
            LocalDaemonRequest::GetUserAppViewFrontend(request) => {
                let Some((binding, view)) = instances.get(owner, &request.view_id) else {
                    return Ok(failed(AppRequestErrorCode::NotFound));
                };
                let (current, frontend) =
                    match self.user_app_frontend(owner, &binding.installation).await? {
                        Ok(view) => view,
                        Err(code) => return Ok(failed(code)),
                    };
                if current.generation != binding.generation
                    || instances.get(owner, &request.view_id).is_none()
                {
                    return Ok(failed(AppRequestErrorCode::Conflict));
                }
                Ok(LocalDaemonResponse::UserAppViewFrontend { view, frontend })
            }
            LocalDaemonRequest::CallUserAppView(request) => {
                if request.method.is_empty() || request.method.len() > 256 {
                    return Ok(failed(AppRequestErrorCode::InvalidRequest));
                }
                // Rows 1176, 2823, 2852: an agent's call in the person's view goes through the
                // same gates as any App call of an agent (approval, confirmation cards and guest
                // consent), never as the person.
                if let Some((reach, agent)) = self
                    .agent_in_the_owners_place(command)
                    .or_else(|| self.assistant_caller(command))
                    .or_else(|| self.local_owner_assistant_caller(command))
                {
                    return Ok(
                        match self
                            .invoke_person_view_as_agent(
                                &reach.run_id,
                                &agent,
                                &request.view_id,
                                &request.method,
                                request.input.clone(),
                            )
                            .await
                        {
                            Ok(result) => LocalDaemonResponse::UserAppViewCallResult {
                                result: Some(result),
                                error: None,
                            },
                            Err(error) => LocalDaemonResponse::UserAppViewCallResult {
                                result: None,
                                error: Some(error),
                            },
                        },
                    );
                }
                if self.is_accepted_outside_agent(command) {
                    let agent = self
                        .asking_agent(&command.caller)
                        .unwrap_or_else(|| "An external agent".into());
                    let call = RemoteCall {
                        owner,
                        view_id: &request.view_id,
                        actor: &format!("outside@{}", command.caller.caller_id),
                        actor_label: &agent,
                        asker: Asker::OutsideAgent(&agent),
                        not_the_owners: None,
                    };
                    return Ok(self.call_person_view(command, call, request).await);
                }
                // Defense-in-depth: no non-terminal caller (such as a guest-started background
                // job) may ever fall through into the person's ungated CallUserAppView path.
                if !command.is_terminal_caller() {
                    return Err(DaemonError::UserDomainRefused {
                        reason: crate::error::UserDomainRefusalReason::NotGranted,
                    });
                }
                let Some((binding, _)) = instances.get(owner, &request.view_id) else {
                    return Ok(failed(AppRequestErrorCode::NotFound));
                };
                instances.renew(owner, &request.view_id, Instant::now());
                let is_meta_method = request.method == "chariox.lease"
                    || request.method == "chariox.panel"
                    || request.method == "chariox.methods";
                let mut pending_guard: Option<PendingOperationGuard> = None;
                let mut _unkeyed_guard: Option<
                    crate::runtime::client_app_view_handoff::UnkeyedCallGuard,
                > = None;
                // Bypass durable receipt persistence ONLY for tools verified as BOTH
                // `idempotentTools` AND part of a group that only reads in the signed release (never for
                // idempotent writes). Validate operation/scope bounds identically, then route
                // verified pure reads through `admit_unkeyed_call` so `PreparingUpdate` barriers
                // still drain and fence them cleanly.
                let mut is_disposable_read = false;
                let keyed_operation_id = match request.operation_id.as_deref() {
                    Some(operation_id) => {
                        if operation_id.is_empty()
                            || operation_id.len() > 128
                            || request
                                .scope_id
                                .as_deref()
                                .is_some_and(|scope| scope.is_empty() || scope.len() > 128)
                        {
                            return Ok(failed(AppRequestErrorCode::InvalidRequest));
                        }
                        let no_mutation_preconditions = request.prepare_save != Some(true)
                            && request.expected_state_revision.is_none()
                            && request.draft_ref.is_none();
                        let is_verified_pure_read = no_mutation_preconditions
                            && instances.is_verified_read_only_idempotent(
                                owner,
                                &binding.installation,
                                binding.generation,
                                &request.method,
                            );
                        is_disposable_read = !is_verified_pure_read
                            && no_mutation_preconditions
                            && instances.is_verified_read_only(
                                owner,
                                &binding.installation,
                                binding.generation,
                                &request.method,
                            );
                        (!is_verified_pure_read).then_some(operation_id)
                    }
                    None => None,
                };
                if let Some(operation_id) = keyed_operation_id {
                    let draft_ref = match request.draft_ref.as_ref() {
                        Some(draft) => match convert_draft_ref(draft) {
                            Ok(converted) => Some(converted),
                            Err(code) => return Ok(failed(code)),
                        },
                        None => None,
                    };
                    let handoff = match self.app_control().handoff_handle().get_or_reopen() {
                        Ok(handoff) => handoff,
                        Err(_) => return Ok(failed(AppRequestErrorCode::StorageUnavailable)),
                    };
                    if handoff
                        .register_installation(owner, &binding.installation, binding.generation)
                        .is_err()
                    {
                        return Ok(failed(AppRequestErrorCode::StorageUnavailable));
                    }
                    let op_key = crate::runtime::client_app_view_handoff::OperationKey {
                        owner_id: owner.to_owned(),
                        scope_id: request
                            .scope_id
                            .clone()
                            .unwrap_or_else(|| request.view_id.clone()),
                        installation_id: binding.installation.clone(),
                        generation: binding.generation,
                        operation_id: operation_id.to_owned(),
                    };
                    let input_digest = crate::runtime::client_app_view_handoff::sha256_hex(
                        &serde_json::to_vec(&request.input).unwrap_or_default(),
                    );
                    let admission_request =
                        crate::runtime::client_app_view_handoff::MutationAdmissionRequest {
                            key: op_key.clone(),
                            view_id: request.view_id.clone(),
                            method: request.method.clone(),
                            input_digest,
                            prepare_save: request.prepare_save.unwrap_or(false),
                            expected_state_revision: request.expected_state_revision.clone(),
                            draft_ref,
                        };
                    match handoff.admit_mutation_with_disposable_read(
                        &admission_request,
                        is_disposable_read,
                        unix_now_ms(),
                    ) {
                        Ok(crate::runtime::client_app_view_handoff::AdmissionDecision::Admitted(
                            _,
                        )) => {
                            pending_guard = Some(PendingOperationGuard::new(handoff, op_key));
                        }
                        Ok(
                            crate::runtime::client_app_view_handoff::AdmissionDecision::Deduplicated(
                                receipt,
                            ),
                        ) => {
                            return Ok(receipt_to_call_result(receipt));
                        }
                        Ok(
                            crate::runtime::client_app_view_handoff::AdmissionDecision::RefusedNotAdmitted {
                                reason,
                                ..
                            },
                        ) => {
                            return Ok(LocalDaemonResponse::UserAppViewCallResult {
                                result: None,
                                error: Some(AppViewChannelError {
                                    message: handoff_refusal_message(&reason).to_owned(),
                                    code: reason,
                                }),
                            });
                        }
                        Err(err) => return Ok(failed(map_handoff_error(err))),
                    }
                } else {
                    if request.prepare_save == Some(true) {
                        return Ok(failed(AppRequestErrorCode::InvalidRequest));
                    }
                    if !is_meta_method {
                        let handoff = match self.app_control().handoff_handle().get_or_reopen() {
                            Ok(handoff) => handoff,
                            Err(_) => return Ok(failed(AppRequestErrorCode::StorageUnavailable)),
                        };
                        if handoff
                            .register_installation(owner, &binding.installation, binding.generation)
                            .is_err()
                        {
                            return Ok(failed(AppRequestErrorCode::StorageUnavailable));
                        }
                        match handoff.admit_unkeyed_call(
                            owner,
                            &binding.installation,
                            binding.generation,
                        ) {
                            Ok(Ok(guard)) => _unkeyed_guard = Some(guard),
                            Ok(Err(reason)) => {
                                return Ok(LocalDaemonResponse::UserAppViewCallResult {
                                    result: None,
                                    error: Some(AppViewChannelError {
                                        code: reason.to_owned(),
                                        message: handoff_refusal_message(reason).to_owned(),
                                    }),
                                });
                            }
                            Err(err) => return Ok(failed(map_handoff_error(err))),
                        }
                    }
                }
                let mut tracked =
                    self.app_control()
                        .views()
                        .track_call(&request.view_id, &request.view_id, None);
                // A Close between lookup and tracking wins, too.
                if instances.get(owner, &request.view_id).is_none() {
                    if let Some(guard) = pending_guard.take() {
                        if guard
                            .settle(
                                crate::runtime::client_app_view_handoff::OperationState::NotAdmitted {
                                    reason: "CANCELLED".to_owned(),
                                },
                            )
                            .is_err()
                        {
                            return Ok(failed(AppRequestErrorCode::StorageUnavailable));
                        }
                    }
                    self.app_control().views().forget_session(&request.view_id);
                    self.app_control().views().keep_pumping(&request.view_id);
                    return Ok(failed(AppRequestErrorCode::NotFound));
                }
                // An open page asks for news all the time, on every screen: only the rest is a press.
                let is_background_poll =
                    super::app_view_runtime::is_background_poll_view_method(&request.method);
                // Track active foreground use so memory-pressure eviction always
                // knows which visible App is currently in front (never lease renewals or polls).
                if !is_meta_method && !is_background_poll {
                    if let Some(lease) = self
                        .app_control()
                        .active_app_lease(owner, &binding.installation)
                    {
                        lease.touch();
                    }
                }
                if !is_background_poll {
                    tracked.pressed_on(self.sound_place(&command.caller, command.same_computer));
                }
                let origin_client = crate::runtime::ui_surface::person_client(&command.caller);
                let result = self
                    .invoke_user_app_view_call_classified(
                        owner,
                        &request.view_id,
                        &binding,
                        &request.method,
                        request.input.clone(),
                        &mut tracked,
                        super::app_view_runtime::ViewCaller::Owner(None),
                        origin_client,
                    )
                    .await;
                if let Some(guard) = pending_guard.take() {
                    let settled = match &result {
                        Ok(value) => {
                            crate::runtime::client_app_view_handoff::OperationState::Committed {
                                result: value.clone(),
                            }
                        }
                        Err(err) => classify_view_call_error(err),
                    };
                    if guard.settle(settled).is_err() {
                        return Ok(failed(AppRequestErrorCode::StorageUnavailable));
                    }
                }
                match result {
                    Ok(result) => Ok(LocalDaemonResponse::UserAppViewCallResult {
                        result: Some(result),
                        error: None,
                    }),
                    Err(classified) => Ok(LocalDaemonResponse::UserAppViewCallResult {
                        result: None,
                        error: Some(classified.error),
                    }),
                }
            }
            LocalDaemonRequest::SubscribeUserAppViews(request) => {
                if request.wait_ms > 25_000 {
                    return Ok(failed(AppRequestErrorCode::InvalidRequest));
                }
                self.owned.sweep_kernel_operation_interactions(false);
                if let Some(after) = request.after {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(request.wait_ms.into()),
                        instances.wait(owner, after),
                    )
                    .await;
                }
                self.owned.sweep_kernel_operation_interactions(false);
                // Capture before the snapshot: any concurrent change is delivered
                // by the next subscription rather than silently skipped.
                let cursor = instances.cursor(owner);
                let handoffs = self
                    .app_control()
                    .handoff_handle()
                    .get_existing()
                    .map(|handoff| handoff.active_notices_for_owner(owner))
                    .unwrap_or_default();
                Ok(LocalDaemonResponse::UserAppViewsChanged {
                    cursor,
                    views: instances.list(owner),
                    interactions: self.owned.user_domain_interactions(owner),
                    handoffs,
                })
            }
            LocalDaemonRequest::AppViewPrepareReady(request) => {
                if request.installation_id.is_empty()
                    || request.installation_id.len() > 128
                    || request.handoff_id.is_empty()
                    || request.handoff_id.len() > 128
                    || request
                        .view_id
                        .as_deref()
                        .is_some_and(|view_id| view_id.is_empty() || view_id.len() > 128)
                {
                    return Ok(failed(AppRequestErrorCode::InvalidRequest));
                }
                let draft_ref = match request.draft_ref.as_ref() {
                    Some(draft) => match convert_draft_ref(draft) {
                        Ok(converted) => Some(converted),
                        Err(code) => return Ok(failed(code)),
                    },
                    None => None,
                };
                let handoff = match self.app_control().handoff_handle().get_or_reopen() {
                    Ok(handoff) => handoff,
                    Err(_) => return Ok(failed(AppRequestErrorCode::StorageUnavailable)),
                };
                match handoff.mark_prepare_ready_for_owner(
                    owner,
                    &request.installation_id,
                    &request.handoff_id,
                    request.view_id.as_deref(),
                    draft_ref,
                    unix_now_ms(),
                ) {
                    Ok(ack) => Ok(LocalDaemonResponse::AppViewPrepareReadyAck {
                        handoff_id: ack.handoff_id,
                        remaining_views: ack.remaining_views as u32,
                        prepare_saves_closed: ack.prepare_saves_closed,
                    }),
                    Err(err) => Ok(failed(map_handoff_error(err))),
                }
            }
            LocalDaemonRequest::GetAppViewOperation(request) => {
                if request.installation_id.is_empty()
                    || request.installation_id.len() > 128
                    || request.scope_id.is_empty()
                    || request.scope_id.len() > 128
                    || request.operation_id.is_empty()
                    || request.operation_id.len() > 128
                {
                    return Ok(failed(AppRequestErrorCode::InvalidRequest));
                }
                let handoff = match self.app_control().handoff_handle().get_or_reopen() {
                    Ok(handoff) => handoff,
                    Err(_) => return Ok(failed(AppRequestErrorCode::StorageUnavailable)),
                };
                let key = crate::runtime::client_app_view_handoff::OperationKey {
                    owner_id: owner.to_owned(),
                    scope_id: request.scope_id.clone(),
                    installation_id: request.installation_id.clone(),
                    generation: request.generation,
                    operation_id: request.operation_id.clone(),
                };
                match handoff.get_operation(&key) {
                    Ok(receipt) => Ok(LocalDaemonResponse::AppViewOperation {
                        receipt: receipt.and_then(|value| serde_json::to_value(value).ok()),
                    }),
                    Err(err) => Ok(failed(map_handoff_error(err))),
                }
            }
            LocalDaemonRequest::AnswerUserDomainInteraction(request) => {
                if request.interaction_id.len() > 128 || request.choice_id.len() > 128 {
                    return Ok(failed(AppRequestErrorCode::InvalidRequest));
                }
                // Do not enter the passkey gate or answered-prompt cache until
                // the owner has a live detached decision reference. Foreign,
                // fabricated and retired references are indistinguishable.
                if !self
                    .owned
                    .user_domain_interactions(owner)
                    .iter()
                    .any(|interaction| interaction.id() == request.interaction_id)
                {
                    return Err(DaemonError::UserDomainRefused {
                        reason: crate::error::UserDomainRefusalReason::NotGranted,
                    });
                }
                let mut answers = self.with_interaction_answerer(&command.caller);
                answers.answers_from_elsewhere = self.who_answers_from_elsewhere(command);
                answers
                    .answer_terminal_runtime_interaction(
                        "",
                        &request.interaction_id,
                        &request.choice_id,
                        None,
                        Some(owner),
                        request.passkey.as_ref(),
                        request.passkey_remember_minutes,
                        command.caller.connection_class,
                    )
                    .await?;
                Ok(LocalDaemonResponse::UserDomainInteractionAnswered {
                    interaction_id: request.interaction_id.clone(),
                })
            }
            _ => unreachable!(),
        }?;
        Ok(response)
    }

    pub fn close_user_app_view(&self, owner: &str, id: &str) {
        let installation = self
            .app_control()
            .user_views()
            .get(owner, id)
            .map(|(binding, _)| binding.installation);
        if let Some(installation_id) = installation.as_deref() {
            if let Some(handoff) = self.app_control().handoff_handle().get_existing() {
                let _ = handoff.unregister_open_view(owner, installation_id, id);
            }
        }
        self.app_control().user_views().close(owner, id);
        if let Some(installation) = installation {
            self.app_control()
                .client_view_vault()
                .close_view(owner, &installation, id, true);
        }
        self.app_control().views().forget_session(id);
        self.app_control().views().keep_pumping(id);
    }

    /// Open a client-rendered instance of the installation's active release.
    pub async fn open_user_app_view(
        &self,
        owner: &str,
        installation: &str,
        host: Option<UserAppViewHost>,
    ) -> Result<Result<(UserAppView, AppFrontendBundle), AppRequestErrorCode>, DaemonError> {
        self.open_user_app_view_with_lease(
            owner,
            installation,
            host,
            crate::runtime::user_app_views::CLIENT_LEASE,
        )
        .await
    }

    /// Open a native user-domain App view with an explicit idle lease duration
    /// (`CLIENT_LEASE` for client-rendered tabs, `ASSISTANT_LEASE` for assistants).
    pub async fn open_user_app_view_with_lease(
        &self,
        owner: &str,
        installation: &str,
        _host: Option<UserAppViewHost>,
        lease: std::time::Duration,
    ) -> Result<Result<(UserAppView, AppFrontendBundle), AppRequestErrorCode>, DaemonError> {
        let instances = self.app_control().user_views();
        let (binding, frontend, view) = loop {
            let (binding, frontend) = match self.user_app_frontend(owner, installation).await? {
                Ok(view) => view,
                Err(code) => return Ok(Err(code)),
            };
            let handoff = match self.app_control().handoff_handle().get_or_reopen() {
                Ok(handoff) => handoff,
                Err(_) => return Ok(Err(AppRequestErrorCode::StorageUnavailable)),
            };
            if handoff
                .register_installation(owner, installation, binding.generation)
                .is_err()
            {
                return Ok(Err(AppRequestErrorCode::StorageUnavailable));
            }
            match handoff.check_open_admission(owner, installation) {
                Ok(crate::runtime::client_app_view_handoff::OpenGate::Held { waiter, .. }) => {
                    if waiter.wait().await.is_err() {
                        return Ok(Err(AppRequestErrorCode::StorageUnavailable));
                    }
                    continue;
                }
                Ok(crate::runtime::client_app_view_handoff::OpenGate::Allowed { .. }) => {}
                Err(err) => return Ok(Err(map_handoff_error(err))),
            }
            let view =
                match instances.open(owner, binding.clone(), &origin_label(owner, installation)) {
                    Ok(view) => view,
                    Err(code) => return Ok(Err(code)),
                };
            match handoff.register_open_view(owner, installation, &view.view_id) {
                Ok(_) => {}
                Err(crate::runtime::client_app_view_handoff::HandoffError::Conflict(_)) => {
                    instances.close(owner, &view.view_id);
                    continue;
                }
                Err(err) => {
                    instances.close(owner, &view.view_id);
                    return Ok(Err(map_handoff_error(err)));
                }
            }
            break (binding, frontend, view);
        };
        self.app_control()
            .views()
            .register(&view.view_id, &view.view_id, binding.clone());
        instances.lease_for(owner, &view.view_id, Instant::now(), lease);
        let state = self.clone();
        let (lease_owner, id) = (owner.to_owned(), view.view_id.clone());
        tokio::spawn(async move { state.close_user_app_view_at_lapse(&lease_owner, &id).await });
        // Uninstall/update can commit while assets are read.
        if !self
            .user_app_generation_live(owner, installation, binding.generation)
            .await
            || instances.get(owner, &view.view_id).is_none()
        {
            self.close_user_app_view(owner, &view.view_id);
            return Ok(Err(AppRequestErrorCode::Conflict));
        }
        if let Some(lease) = self.app_control().active_app_lease(owner, installation) {
            lease.touch();
        } else {
            // Opening an App window starts its worker immediately (including after a prior
            // crash or dormancy pause) so the first call attaches to the live start.
            let state = self.clone();
            let (warm_owner, warm_installation) = (owner.to_owned(), installation.to_owned());
            tokio::spawn(async move {
                let _ = state
                    .app_lease_on_demand_for_person(&warm_owner, &warm_installation)
                    .await;
            });
        }
        Ok(Ok((view, without_files(frontend))))
    }

    /// A client-rendered view ends when its client stops renewing the lease.
    pub async fn close_user_app_view_at_lapse(&self, owner: &str, id: &str) {
        let instances = self.app_control().user_views();
        while let Some(deadline) = instances.lease_deadline(id) {
            tokio::time::sleep_until(deadline).await;
            if instances
                .lease_deadline(id)
                .is_some_and(|renewed| renewed <= Instant::now())
            {
                self.close_user_app_view(owner, id);
                break;
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_user_app_view_call(
        &self,
        owner: &str,
        view_id: &str,
        binding: &AppViewBinding,
        method: &str,
        input: serde_json::Value,
        tracked: &mut crate::runtime::app_views::ViewCall,
        caller: super::app_view_runtime::ViewCaller<'_>,
    ) -> Result<serde_json::Value, AppViewChannelError> {
        self.invoke_user_app_view_call_classified(
            owner, view_id, binding, method, input, tracked, caller, None,
        )
        .await
        .map_err(|classified| classified.error)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_user_app_view_call_classified(
        &self,
        owner: &str,
        view_id: &str,
        binding: &AppViewBinding,
        method: &str,
        input: serde_json::Value,
        tracked: &mut crate::runtime::app_views::ViewCall,
        caller: super::app_view_runtime::ViewCaller<'_>,
        origin_client: Option<crate::runtime::ui_surface::UiClient>,
    ) -> Result<serde_json::Value, super::app_view_runtime::ClassifiedViewCallError> {
        use super::app_view_runtime::{ClassifiedViewCallError, ViewCallErrorDisposition};
        if self
            .app_control()
            .user_views()
            .get(owner, view_id)
            .is_none()
            || tracked.is_cancelled()
        {
            return Err(ClassifiedViewCallError {
                error: super::app_view_runtime::view_error("CANCELLED", "App view closed"),
                disposition: ViewCallErrorDisposition::NotAdmitted,
            });
        }
        if let Some(agent) = caller.agent() {
            let user = self.provider_account_authority_owner_user_id(agent.owner_user_id());
            if !self
                .user_domain_owner_aliases(&user)
                .iter()
                .any(|alias| alias == owner)
            {
                return Err(ClassifiedViewCallError {
                    error: super::app_view_runtime::agent_not_granted(),
                    disposition: ViewCallErrorDisposition::DomainRefusal,
                });
            }
            let fence = self.owned.kernel_browser_host.run_fence(&user, agent.id());
            tracked.retain_run_fence(fence);
        }
        if method == "chariox.lease" {
            let lease_ms = self
                .app_control()
                .user_views()
                .lease_duration(view_id)
                .unwrap_or(crate::runtime::user_app_views::CLIENT_LEASE)
                .as_millis();
            return Ok(serde_json::json!({ "lease_ms": lease_ms }));
        }
        if method == "chariox.panel" {
            return Ok(serde_json::json!({"placement": "none", "minimized": false}));
        }
        if method == "chariox.methods" {
            let (_, facts) = self
                .check_inspected_release(None, binding)
                .await
                .map_err(|_| ClassifiedViewCallError {
                    error: super::app_view_runtime::view_error(
                        "APP_VIEW_STALE",
                        "The App release changed; reopen its view",
                    ),
                    disposition: ViewCallErrorDisposition::DomainRefusal,
                })?;
            return Ok(declared_methods_payload(binding, &facts.declared, None));
        }
        if method == "chariox.images.load" {
            // An agent reads the view as it is; only the person's view of a trusted App loads images.
            if caller.agent().is_some() {
                return Err(ClassifiedViewCallError {
                    error: super::app_view_runtime::view_error(
                        "OWNER_ONLY",
                        "Only the person viewing the App can load its remote images",
                    ),
                    disposition: ViewCallErrorDisposition::NotAdmitted,
                });
            }
            return self
                .load_user_app_view_images(binding, input)
                .await
                .map_err(|error| ClassifiedViewCallError {
                    error,
                    disposition: ViewCallErrorDisposition::DomainRefusal,
                });
        }
        if matches!(
            method,
            "chariox.oauth.start" | "chariox.oauth.status" | "chariox.oauth.cancel"
        ) {
            if caller.agent().is_some() {
                return Err(ClassifiedViewCallError {
                    error: super::app_view_runtime::view_error(
                        "OWNER_ONLY",
                        "Interactive OAuth flows require the App owner",
                    ),
                    disposition: ViewCallErrorDisposition::NotAdmitted,
                });
            }
            return self
                .call_user_app_view_oauth(
                    owner,
                    origin_client,
                    &binding.installation,
                    method,
                    input,
                )
                .await
                .map_err(|error| ClassifiedViewCallError {
                    error,
                    disposition: ViewCallErrorDisposition::DomainRefusal,
                });
        }
        self.invoke_app_view_tool_classified(caller, binding, method, input, tracked)
            .await
    }

    /// Row 961: the remote images of what the view shows, fetched by the kernel
    /// and answered as data: URLs (see `app_http::image_load`).
    pub async fn load_user_app_view_images(
        &self,
        binding: &AppViewBinding,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        use crate::runtime::app_http::image_load;
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ImagesInput {
            pub urls: Vec<String>,
        }
        let parsed: ImagesInput = serde_json::from_value(input).map_err(|_| {
            super::app_view_runtime::view_error(
                "INVALID_INPUT",
                "urls must be a list of image addresses",
            )
        })?;
        // Fetching for a view is an egress path, so only an App the kernel itself trusts by its
        // publisher signature (a built-in pin) may use it; an untrusted App keeps zero egress.
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (binding.owner.clone(), binding.installation.clone());
        let trusted = tokio::task::spawn_blocking(move || {
            store.app_installation_is_kernel_pinned(&owner, &installation)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false);
        if !trusted {
            return Err(super::app_view_runtime::view_error(
                "NOT_TRUSTED",
                "Only an App the kernel trusts by its publisher signature can load remote images",
            ));
        }
        if parsed.urls.is_empty() || parsed.urls.len() > image_load::MAX_IMAGES {
            return Err(super::app_view_runtime::view_error(
                "INVALID_INPUT",
                &format!("urls holds 1 to {} image addresses", image_load::MAX_IMAGES),
            ));
        }
        let images = image_load::load_images(
            self.app_control().lifecycle().http_limits(),
            self.owned.durable_state_store.clone(),
            &binding.owner,
            &binding.installation,
            &parsed.urls,
        )
        .await
        .map_err(|_| {
            super::app_view_runtime::view_error(
                "NETWORK_UNAVAILABLE",
                "This kernel cannot reach the network to load images",
            )
        })?;
        Ok(serde_json::json!({ "images": images }))
    }

    pub async fn call_user_app_view_oauth(
        &self,
        owner: &str,
        origin_client: Option<crate::runtime::ui_surface::UiClient>,
        installation_id: &str,
        method: &str,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ViewStartOAuthInput {
            pub sign_in: String,
            pub account: String,
            pub email: String,
            #[serde(default)]
            pub session_id: Option<String>,
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ViewFlowIdInput {
            pub flow_id: String,
        }

        match method {
            "chariox.oauth.start" => {
                let parsed: ViewStartOAuthInput = serde_json::from_value(input).map_err(|_| {
                    super::app_view_runtime::view_error(
                        "INVALID_INPUT",
                        "Invalid OAuth start parameters",
                    )
                })?;
                let request = crate::local::StartAppOAuthRequest {
                    installation_id: installation_id.to_owned(),
                    sign_in: parsed.sign_in,
                    account: parsed.account,
                    email: parsed.email,
                    present_in_session_id: parsed.session_id,
                };
                match self
                    .start_app_oauth_flow(
                        owner.to_owned(),
                        origin_client,
                        super::app_oauth_presentation::SignInAsker::Person,
                        &request,
                    )
                    .await
                {
                    LocalDaemonResponse::AppOAuthFlow(summary) => serde_json::to_value(summary)
                        .map_err(|_| {
                            super::app_view_runtime::view_error(
                                "INTERNAL_ERROR",
                                "Failed encoding OAuth flow summary",
                            )
                        }),
                    LocalDaemonResponse::AppRequestFailed { code } => {
                        let msg = format!("OAuth flow start refused ({code:?})");
                        Err(super::app_view_runtime::view_error(
                            "OAUTH_START_REFUSED",
                            &msg,
                        ))
                    }
                    _ => Err(super::app_view_runtime::view_error(
                        "INTERNAL_ERROR",
                        "Unexpected response starting OAuth flow",
                    )),
                }
            }
            "chariox.oauth.status" => {
                let parsed: ViewFlowIdInput = serde_json::from_value(input).map_err(|_| {
                    super::app_view_runtime::view_error("INVALID_INPUT", "flow_id is required")
                })?;
                let Some(snap) = self
                    .app_control()
                    .oauth_flows()
                    .get_flow(owner, &parsed.flow_id)
                    .filter(|snap| snap.installation_id == installation_id)
                else {
                    return Err(super::app_view_runtime::view_error(
                        "NOT_FOUND",
                        "OAuth flow not found",
                    ));
                };
                serde_json::to_value(super::app_control_requests::map_oauth_flow_summary(snap))
                    .map_err(|_| {
                        super::app_view_runtime::view_error(
                            "INTERNAL_ERROR",
                            "Failed encoding OAuth flow summary",
                        )
                    })
            }
            "chariox.oauth.cancel" => {
                let parsed: ViewFlowIdInput = serde_json::from_value(input).map_err(|_| {
                    super::app_view_runtime::view_error("INVALID_INPUT", "flow_id is required")
                })?;
                let owned_by_app = self
                    .app_control()
                    .oauth_flows()
                    .get_flow(owner, &parsed.flow_id)
                    .is_some_and(|snap| snap.installation_id == installation_id);
                if !owned_by_app {
                    return Err(super::app_view_runtime::view_error(
                        "NOT_FOUND",
                        "OAuth flow not found",
                    ));
                }
                let Some(snap) = self
                    .app_control()
                    .oauth_flows()
                    .cancel_flow(owner, &parsed.flow_id)
                else {
                    return Err(super::app_view_runtime::view_error(
                        "NOT_FOUND",
                        "OAuth flow not found",
                    ));
                };
                serde_json::to_value(super::app_control_requests::map_oauth_flow_summary(snap))
                    .map_err(|_| {
                        super::app_view_runtime::view_error(
                            "INTERNAL_ERROR",
                            "Failed encoding OAuth flow summary",
                        )
                    })
            }
            _ => unreachable!(),
        }
    }

    pub async fn user_app_generation_live(
        &self,
        owner: &str,
        installation: &str,
        generation: u64,
    ) -> bool {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || {
            store
                .active_app_release(&owner, &installation)
                .is_ok_and(|release| release.generation() == generation)
        })
        .await
        .unwrap_or(false)
    }

    /// A client fetches and verifies its own view (`ClientAppViewRequest`): every reply
    /// names the entry and holds no files, so it stays within one relay reply whatever the size
    /// of the view.
    pub async fn user_app_frontend(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<Result<(AppViewBinding, AppFrontendBundle), AppRequestErrorCode>, DaemonError> {
        if installation.is_empty() || installation.len() > 128 {
            return Ok(Err(AppRequestErrorCode::InvalidRequest));
        }
        let _permit = match self.app_control().try_admit() {
            Ok(permit) => permit,
            Err(code) => return Ok(Err(code)),
        };
        let store = self.owned.durable_state_store.clone();
        let (view_owner, view_installation) = (owner.to_owned(), installation.to_owned());
        let assets = match tokio::task::spawn_blocking(move || {
            store.app_view_release_without_files(&view_owner, &view_installation)
        })
        .await
        {
            Ok(Ok(assets)) => assets,
            Ok(Err(crate::durable_state::app_view_assets::AppViewAssetsError::Release(
                crate::durable_state::app_active_release::ActiveReleaseError::IncompatibleContract,
            ))) => {
                return Err(DaemonError::RelayTransport {
                    operation: "user_app_view.open",
                    code: "app_update_required".into(),
                    message: "This App needs an update to open on this version of Chariox. Update it from the Store.".into(),
                    retryable: false,
                });
            }
            Ok(Err(error)) => {
                use crate::durable_state::app_view_assets::AppViewAssetsError;
                return Ok(Err(match error {
                    AppViewAssetsError::NotFound | AppViewAssetsError::Inactive { .. } => {
                        AppRequestErrorCode::NotFound
                    }
                    AppViewAssetsError::NoView => AppRequestErrorCode::InvalidRequest,
                    AppViewAssetsError::TooLarge => AppRequestErrorCode::LimitExceeded,
                    _ => AppRequestErrorCode::StorageUnavailable,
                }));
            }
            Err(_) => return Ok(Err(AppRequestErrorCode::StorageUnavailable)),
        };
        let binding = AppViewBinding {
            owner: owner.into(),
            installation: installation.into(),
            generation: assets.generation,
            panel: Default::default(),
            logical_tab: None,
        };
        let read_only_idempotent: std::collections::HashSet<String> =
            assets.read_only_idempotent_tools.iter().cloned().collect();
        let read_only: std::collections::HashSet<String> =
            assets.read_only_tools.iter().cloned().collect();
        self.app_control()
            .user_views()
            .remember_tool_read_classification(
                owner,
                installation,
                assets.generation,
                read_only_idempotent,
                read_only,
            );
        let (entry, assets) = view_assets(assets);
        Ok(Ok((binding, AppFrontendBundle { entry, assets,
            content_security_policy: "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'; sandbox allow-scripts allow-same-origin allow-forms".into(),
            iframe_sandbox: "allow-scripts allow-same-origin allow-forms".into(),
        })))
    }
}

/// What a reply carries of the frontend: the entry and the policy, never the files.
pub fn without_files(frontend: AppFrontendBundle) -> AppFrontendBundle {
    AppFrontendBundle {
        assets: Vec::new(),
        ..frontend
    }
}

pub fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

pub fn convert_draft_ref(
    draft: &AppViewDraftRef,
) -> Result<crate::runtime::client_app_view_handoff::DraftRef, AppRequestErrorCode> {
    if draft.ref_id.is_empty()
        || draft.ref_id.len() > 128
        || draft.sha256.len() != 64
        || draft.entity_id.is_empty()
        || draft.entity_id.len() > 256
        || draft.base_revision.len() > 256
    {
        return Err(AppRequestErrorCode::InvalidRequest);
    }
    if draft.total_bytes > crate::runtime::client_app_view_handoff::MAX_HOST_DRAFT_BYTES as u64 {
        return Err(AppRequestErrorCode::LimitExceeded);
    }
    Ok(crate::runtime::client_app_view_handoff::DraftRef {
        ref_id: draft.ref_id.clone(),
        total_bytes: draft.total_bytes as usize,
        sha256: draft.sha256.clone(),
        entity_id: draft.entity_id.clone(),
        base_revision: draft.base_revision.clone(),
    })
}

pub fn map_handoff_error(
    error: crate::runtime::client_app_view_handoff::HandoffError,
) -> AppRequestErrorCode {
    use crate::runtime::client_app_view_handoff::HandoffError;
    match error {
        HandoffError::InvalidRequest(_) | HandoffError::IntegrityMismatch(_) => {
            AppRequestErrorCode::InvalidRequest
        }
        HandoffError::NotFound(_) => AppRequestErrorCode::NotFound,
        HandoffError::Conflict(_) => AppRequestErrorCode::Conflict,
        HandoffError::LimitExceeded(_) => AppRequestErrorCode::LimitExceeded,
        HandoffError::Storage(_) => AppRequestErrorCode::StorageUnavailable,
    }
}

pub fn handoff_refusal_message(reason: &str) -> &'static str {
    if reason == crate::runtime::client_app_view_handoff::REASON_APP_VIEW_STALE {
        "App view generation is stale; reopen the App view"
    } else if reason == crate::runtime::client_app_view_handoff::REASON_APP_UPDATE_PREPARING {
        "App update is preparing; retry after the new generation opens"
    } else {
        "App view operation was not admitted"
    }
}

pub fn receipt_to_call_result(
    receipt: crate::runtime::client_app_view_handoff::OperationReceipt,
) -> LocalDaemonResponse {
    use crate::runtime::client_app_view_handoff::OperationState;
    match receipt.state {
        OperationState::Committed { result } => LocalDaemonResponse::UserAppViewCallResult {
            result: Some(result),
            error: None,
        },
        OperationState::Pending => LocalDaemonResponse::UserAppViewCallResult {
            result: None,
            error: Some(AppViewChannelError {
                code: "OPERATION_PENDING".to_owned(),
                message: "App view operation is already in progress".to_owned(),
            }),
        },
        OperationState::NotAdmitted { reason } => LocalDaemonResponse::UserAppViewCallResult {
            result: None,
            error: Some(AppViewChannelError {
                message: handoff_refusal_message(&reason).to_owned(),
                code: reason,
            }),
        },
        OperationState::TerminalOutcome { reason, .. } => {
            LocalDaemonResponse::UserAppViewCallResult {
                result: None,
                error: Some(AppViewChannelError {
                    code: reason,
                    message: "App view operation completed with a terminal outcome".to_owned(),
                }),
            }
        }
        OperationState::UpdatePreempted { reason, .. } => {
            LocalDaemonResponse::UserAppViewCallResult {
                result: None,
                error: Some(AppViewChannelError {
                    code: reason,
                    message: "App view operation was preempted by an update".to_owned(),
                }),
            }
        }
    }
}

pub struct PendingOperationGuard {
    pub handoff: crate::runtime::client_app_view_handoff::ClientAppViewHandoffCoordinator,
    pub key: crate::runtime::client_app_view_handoff::OperationKey,
    pub settled: bool,
}

impl PendingOperationGuard {
    pub fn new(
        handoff: crate::runtime::client_app_view_handoff::ClientAppViewHandoffCoordinator,
        key: crate::runtime::client_app_view_handoff::OperationKey,
    ) -> Self {
        Self {
            handoff,
            key,
            settled: false,
        }
    }

    pub fn settle(
        mut self,
        state: crate::runtime::client_app_view_handoff::OperationState,
    ) -> Result<(), crate::runtime::client_app_view_handoff::HandoffError> {
        self.settled = true;
        if let Err(err) = self
            .handoff
            .settle_mutation(&self.key, state, unix_now_ms())
        {
            let _ = self.handoff.fence_storage_error(
                &self.key.owner_id,
                &self.key.installation_id,
                None,
                format!("failed to persist settled operation receipt: {err}"),
            );
            return Err(err);
        }
        Ok(())
    }
}

impl Drop for PendingOperationGuard {
    fn drop(&mut self) {
        if !self.settled {
            let state = crate::runtime::client_app_view_handoff::OperationState::UpdatePreempted {
                reason: "CALL_DROPPED_AMBIGUOUS".to_owned(),
                effect_none: false,
            };
            if let Err(err) = self
                .handoff
                .settle_mutation(&self.key, state, unix_now_ms())
            {
                let _ = self.handoff.fence_storage_error(
                    &self.key.owner_id,
                    &self.key.installation_id,
                    None,
                    format!("failed to settle dropped operation receipt: {err}"),
                );
            }
        }
    }
}

pub fn classify_view_call_error(
    classified: &super::app_view_runtime::ClassifiedViewCallError,
) -> crate::runtime::client_app_view_handoff::OperationState {
    use super::app_view_runtime::ViewCallErrorDisposition;
    use crate::runtime::client_app_view_handoff::{OperationState, TerminalOutcomeStatus};
    let code = classified.error.code.as_str();
    match classified.disposition {
        // Call was refused before the worker saw it (zero effect): safe to retry with attempt += 1.
        ViewCallErrorDisposition::NotAdmitted => OperationState::NotAdmitted {
            reason: code.to_owned(),
        },
        // Call failed or was interrupted after reaching execution/commit: ambiguous, manual recovery.
        ViewCallErrorDisposition::AmbiguousExecution => OperationState::UpdatePreempted {
            reason: code.to_owned(),
            effect_none: false,
        },
        // Schema/method validation failure or typed error returned by the App handler itself.
        ViewCallErrorDisposition::DomainRefusal => match code {
            "USER_CANCELED" => OperationState::TerminalOutcome {
                status: TerminalOutcomeStatus::UserCanceled,
                reason: code.to_owned(),
            },
            "APPROVAL_DENIED" => OperationState::TerminalOutcome {
                status: TerminalOutcomeStatus::ApprovalDenied,
                reason: code.to_owned(),
            },
            "CONFIRMATION_DECLINED" => OperationState::TerminalOutcome {
                status: TerminalOutcomeStatus::ConfirmationDeclined,
                reason: code.to_owned(),
            },
            "CONFIRMATION_EXPIRED" => OperationState::TerminalOutcome {
                status: TerminalOutcomeStatus::ConfirmationExpired,
                reason: code.to_owned(),
            },
            _ => OperationState::TerminalOutcome {
                status: TerminalOutcomeStatus::DomainRefusal,
                reason: code.to_owned(),
            },
        },
    }
}

/// Signed method schema discovery response for `CallUserAppView` (`chariox.methods`).
pub(crate) fn declared_methods_payload(
    binding: &AppViewBinding,
    methods: &[chariox_app_package::v2::UiActionDeclaration],
    groups: Option<Vec<serde_json::Value>>,
) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "installation_id": binding.installation,
        "generation": binding.generation.to_string(),
        "methods": methods,
    });
    if let Some(groups) = groups {
        payload["groups"] = serde_json::Value::Array(groups);
    }
    payload
}

/// Rows 1176, 2823: what an agent does with the person's App views: open, list, inspect, close and
/// call them. The rest of the person's frontend (their client's App delivery and Vault fills)
/// stays theirs.
pub fn agent_app_view_request(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::OpenUserAppView(_)
            | LocalDaemonRequest::ListUserAppViews(_)
            | LocalDaemonRequest::CloseUserAppView(_)
            | LocalDaemonRequest::CallUserAppView(_)
    ) || matches!(
        request,
        LocalDaemonRequest::InspectAppView(inspect) if inspect.session_id.is_empty()
    )
}

impl KernelRuntimeState {
    async fn call_person_view(
        &self,
        command: &KernelCommand,
        call: RemoteCall<'_>,
        request: &CallUserAppViewRequest,
    ) -> LocalDaemonResponse {
        let input = request.input.clone();
        let (result, error) = match self
            .invoke_person_view_from_no_room(command, call, &request.method, input)
            .await
        {
            Ok(result) => (Some(result), None),
            Err(error) => (None, Some(error)),
        };
        LocalDaemonResponse::UserAppViewCallResult { result, error }
    }

    /// The person's App views for an agent on another machine that acts for the owner: their
    /// assistant (row 1176), another agent of theirs (row 2823), or an outside agent they accepted
    /// there (row 2776), as its kernel vouched. It opens, lists, inspects and closes as the person's view and
    /// calls through `invoke_person_view_from_no_room`.
    pub async fn remote_agent_app_view_request(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
        origin: &crate::local::OnBehalfOf,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let owner = crate::runtime::app_control::owner(command).map_err(|_| {
            DaemonError::UserDomainRefused {
                reason: crate::error::UserDomainRefusalReason::NotGranted,
            }
        })?;
        match request {
            LocalDaemonRequest::OpenUserAppView(open) => {
                return Ok(
                    match self
                        .open_user_app_view_with_lease(
                            &owner,
                            &open.installation_id,
                            open.host,
                            crate::runtime::user_app_views::ASSISTANT_LEASE,
                        )
                        .await?
                    {
                        Ok((view, frontend)) => {
                            LocalDaemonResponse::UserAppViewOpened { view, frontend }
                        }
                        Err(code) => crate::runtime::app_control::failed(code),
                    },
                );
            }
            LocalDaemonRequest::InspectAppView(inspect) if inspect.session_id.is_empty() => {
                return self.inspect_app_view(owner, inspect).await;
            }
            LocalDaemonRequest::CallUserAppView(_) => {}
            _ => return self.user_app_view_request(&owner, command, request).await,
        }
        let LocalDaemonRequest::CallUserAppView(call) = request else {
            unreachable!();
        };
        // How the origin names itself and its agent, shown on the person's card and rules list.
        let shown =
            |name: &str| -> String { name.chars().filter(|c| !c.is_control()).take(64).collect() };
        let machine = shown(
            origin
                .origin_name
                .as_deref()
                .unwrap_or(&origin.origin_kernel),
        );
        let agent_owned = shown(origin.harness.trim_end_matches(" (Chariox agent)"));
        let agent = agent_owned.trim();
        let (actor, actor_label, asker) = if origin.is_owner_assistant() {
            let label = if agent.is_empty() {
                format!("Assistant on {machine}")
            } else {
                format!("{agent} on {machine}")
            };
            (
                format!("assistant@{}", origin.agent_there()),
                label,
                Asker::AssistantOn(&machine),
            )
        } else {
            let (kind, fallback_who) = match ForwardedAgent::of(origin) {
                ForwardedAgent::InChariox { .. } => ("agent", "Agent"),
                ForwardedAgent::OutsideChariox { .. } => ("outside", "External agent"),
            };
            let who = if agent.is_empty() {
                fallback_who
            } else {
                agent
            };
            (
                format!("{kind}@{}", origin.agent_there()),
                format!("{who} on {machine}"),
                Asker::AgentOn {
                    agent: who,
                    machine: &machine,
                },
            )
        };
        let not_the_owners = self.why_not_the_owners_there(&owner, origin);
        let from_there = RemoteCall {
            owner: &owner,
            view_id: &call.view_id,
            actor: &actor,
            actor_label: &actor_label,
            asker,
            not_the_owners: not_the_owners.as_deref(),
        };
        Ok(self.call_person_view(command, from_there, call).await)
    }

    /// The assistant behind `command`, when an assistant sent it through its run's reach.
    pub fn assistant_caller(
        &self,
        command: &KernelCommand,
    ) -> Option<(
        crate::runtime::state::reach::ReachCaller,
        crate::agent::AgentInstance,
    )> {
        let caller = &command.caller;
        if caller.metaagent_id.is_some()
            || caller.connection_class != Some(crate::local::KernelConnectionClass::KernelAgent)
            || !caller
                .caller_id
                .starts_with(crate::runtime::state::reach::REACH_PREFIX)
            || self.is_background_work_for_a_guest(caller)
            || !self.owner_consent(command).carries_owners_consent()
        {
            return None;
        }
        self.owner_assistant(&caller.caller_id)
    }

    /// A live local Assistant of the owner, including on a guest turn (never a guest-started
    /// background job), so `CallUserAppView` enters `door()` where spends return
    /// `OWNER_HAS_TO_ASK` while non-money `Allow` actions still run (row 2852).
    fn local_owner_assistant_caller(
        &self,
        command: &KernelCommand,
    ) -> Option<(
        crate::runtime::state::reach::ReachCaller,
        crate::agent::AgentInstance,
    )> {
        let caller = &command.caller;
        if caller.metaagent_id.is_some()
            || caller.connection_class != Some(crate::local::KernelConnectionClass::KernelAgent)
            || !caller
                .caller_id
                .starts_with(crate::runtime::state::reach::REACH_PREFIX)
            || self.is_background_work_for_a_guest(caller)
        {
            return None;
        }
        let reach = self.reach_for_id(&caller.caller_id)?;
        let agent = self.owned.agent_store.get_agent(&reach.agent_id).ok()?;
        (self.is_owner_assistant_agent(&agent)
            && reach.owner_user_id == crate::runtime::command::command_caller_user_id(command))
        .then_some((reach, agent))
    }
}

#[cfg(test)]
pub mod handoff_error_classification_tests {
    use super::classify_view_call_error;
    use crate::durable_state::app_tools::AppToolsError;
    use crate::runtime::app_call_errors;
    use crate::runtime::app_worker::AppWorkerError;
    use crate::runtime::client_app_view_handoff::{OperationState, TerminalOutcomeStatus};
    use crate::runtime::state::app_view_runtime::{
        app_error_classified, view_error, ClassifiedViewCallError, ViewCallErrorDisposition,
    };
    use chariox_app_runtime::app_catalog::CatalogError;
    use chariox_app_runtime::wire::RemoteError;

    fn mk(code: &str, disposition: ViewCallErrorDisposition) -> ClassifiedViewCallError {
        ClassifiedViewCallError {
            error: view_error(code, "test"),
            disposition,
        }
    }

    #[test]
    fn maps_real_invoke_app_view_tool_errors_by_execution_phase() {
        // Pre-execution zero-effect refusals -> NotAdmitted (retryable with attempt += 1).
        let (updating_code, _) = app_call_errors::updating();
        let (busy_code, _) = app_call_errors::admission_busy();
        for code in [
            "APP_VIEW_STALE",
            updating_code.as_str(),
            busy_code.as_str(),
            "APP_UNAVAILABLE",
            "CANCELLED",
        ] {
            assert_eq!(
                classify_view_call_error(&mk(code, ViewCallErrorDisposition::NotAdmitted)),
                OperationState::NotAdmitted {
                    reason: code.to_owned()
                },
                "pre-execution {code} must map to NotAdmitted"
            );
        }

        // Post-enqueue / post-reply failures -> UpdatePreempted { effect_none: false } (manual recovery).
        let (uncertain_code, _) = app_call_errors::reply_unrecorded();
        let (deadline_code, _) = app_call_errors::worker_call_error(&AppWorkerError::Deadline);
        let (mem_code, _) = app_call_errors::worker_call_error(&AppWorkerError::MemoryLimit);
        let (in_flight_updating_code, _) =
            app_call_errors::worker_call_error(&AppWorkerError::Updating);
        let (worker_err_code, _) = app_call_errors::worker_call_error(&AppWorkerError::Unavailable);
        for code in [
            uncertain_code.as_str(),
            deadline_code.as_str(),
            mem_code.as_str(),
            in_flight_updating_code.as_str(),
            worker_err_code.as_str(),
            "APP_UNAVAILABLE",
            "CANCELLED",
        ] {
            assert_eq!(
                classify_view_call_error(&mk(code, ViewCallErrorDisposition::AmbiguousExecution)),
                OperationState::UpdatePreempted {
                    reason: code.to_owned(),
                    effect_none: false
                },
                "post-execution {code} must map to ambiguous UpdatePreempted"
            );
        }

        // accept_app_tool_reply classification: App's own RemoteError is DomainRefusal,
        // while output-schema, deadline, worker, or storage failures are AmbiguousExecution.
        let app_conflict =
            app_error_classified(AppToolsError::Catalog(CatalogError::Worker(RemoteError {
                code: "CONFLICT".into(),
                message: "stale revision".into(),
                retryable: Some(false),
            })));
        assert_eq!(
            classify_view_call_error(&app_conflict),
            OperationState::TerminalOutcome {
                status: TerminalOutcomeStatus::DomainRefusal,
                reason: "CONFLICT".into(),
            }
        );

        let app_declined =
            app_error_classified(AppToolsError::Catalog(CatalogError::Worker(RemoteError {
                code: "CONFIRMATION_DECLINED".into(),
                message: "owner declined".into(),
                retryable: Some(false),
            })));
        assert_eq!(
            classify_view_call_error(&app_declined),
            OperationState::TerminalOutcome {
                status: TerminalOutcomeStatus::ConfirmationDeclined,
                reason: "CONFIRMATION_DECLINED".into(),
            }
        );

        let invalid_output = app_error_classified(AppToolsError::Catalog(CatalogError::Output));
        assert_eq!(
            classify_view_call_error(&invalid_output),
            OperationState::UpdatePreempted {
                reason: "INVALID_OUTPUT".into(),
                effect_none: false,
            }
        );

        let reply_deadline = app_error_classified(AppToolsError::Catalog(CatalogError::Deadline));
        assert_eq!(
            classify_view_call_error(&reply_deadline),
            OperationState::UpdatePreempted {
                reason: "DEADLINE_EXCEEDED".into(),
                effect_none: false,
            }
        );

        let worker_mem = app_error_classified(AppToolsError::Worker(AppWorkerError::MemoryLimit));
        assert_eq!(
            classify_view_call_error(&worker_mem),
            OperationState::UpdatePreempted {
                reason: "APP_MEMORY_LIMIT".into(),
                effect_none: false,
            }
        );
    }
}
