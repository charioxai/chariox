// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Shared authenticated terminal adapter. Slow work is owned after a durable ACK.
use super::*;
use crate::durable_state::app_installation_operations::{
    DeploymentInstall, InstallConsent, InstallInput, UpdateTarget,
};
use crate::{local::*, runtime::command::KernelCommand};

fn failed(code: AppRequestErrorCode) -> LocalDaemonResponse {
    LocalDaemonResponse::AppRequestFailed { code }
}
pub fn code(error: InstallOperationError) -> AppRequestErrorCode {
    match error {
        InstallOperationError::Invalid => AppRequestErrorCode::InvalidRequest,
        InstallOperationError::NotFound => AppRequestErrorCode::NotFound,
        InstallOperationError::Limit => AppRequestErrorCode::LimitExceeded,
        InstallOperationError::Storage | InstallOperationError::CommitUnknown => {
            AppRequestErrorCode::StorageUnavailable
        }
        InstallOperationError::SchemaDowngrade => AppRequestErrorCode::InvalidRequest,
        _ => AppRequestErrorCode::Conflict,
    }
}
pub fn projection(value: InstallOperation) -> LocalDaemonResponse {
    let prepared = value.phase != InstallPhase::Preparing && value.review.is_some();
    LocalDaemonResponse::AppInstallOperationStatus {
        operation: AppInstallOperationSummary {
            request_id: value.request_id,
            phase: match value.phase {
                InstallPhase::Preparing => AppInstallOperationPhase::Preparing,
                // Approved but not yet started (for example waiting for a
                // worker slot): the person's part is done.
                InstallPhase::AwaitingApproval if value.approved => {
                    AppInstallOperationPhase::Queued
                }
                InstallPhase::AwaitingApproval => AppInstallOperationPhase::AwaitingApproval,
                InstallPhase::Starting => AppInstallOperationPhase::Starting,
                InstallPhase::Committed => AppInstallOperationPhase::Committed,
                InstallPhase::Cancelled => AppInstallOperationPhase::Cancelled,
                InstallPhase::Failed => AppInstallOperationPhase::Failed,
            },
            installation_id: prepared.then_some(value.token.installation_id),
            generation: prepared.then(|| value.token.generation.to_string()),
            package_digest: value.package_digest,
            interaction_id: value.interaction_id,
            failure: value.failure,
        },
    }
}
fn identity(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}
impl AppInstallControl {
    pub async fn execute(
        &self,
        runtime: &KernelRuntimeState,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Option<LocalDaemonResponse> {
        let update = matches!(request, LocalDaemonRequest::BeginAppUpdate(_));
        let consent = runtime.app_install_consent(command, update);
        // The kernel's own updates have these ids, and the owner's agent may answer their question:
        // nobody begins one under such an id and answers it then.
        if let LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest { request_id, .. })
        | LocalDaemonRequest::BeginAppUpdate(BeginAppUpdateRequest { request_id, .. }) = request
        {
            if crate::runtime::store::is_auto_update_request_id(request_id) {
                return Some(failed(AppRequestErrorCode::InvalidRequest));
            }
        }
        self.execute_with_consent(runtime, command, request, consent)
            .await
    }

    pub async fn execute_with_consent(
        &self,
        runtime: &KernelRuntimeState,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
        consent: InstallConsent,
    ) -> Option<LocalDaemonResponse> {
        let request_id = match request {
            LocalDaemonRequest::BeginAppInstall(value) => &value.request_id,
            LocalDaemonRequest::BeginAppUpdate(value) => &value.request_id,
            LocalDaemonRequest::GetAppInstallOperation(value)
            | LocalDaemonRequest::CancelAppInstallOperation(value) => &value.request_id,
            _ => return None,
        };
        let owner = match super::super::app_control::owner(command) {
            Ok(owner) => owner,
            Err(code) => return Some(failed(code)),
        };
        if !identity(request_id) {
            return Some(failed(AppRequestErrorCode::InvalidRequest));
        }
        if self.0.stopped.load(Ordering::Acquire) {
            return Some(failed(AppRequestErrorCode::StorageUnavailable));
        }
        let begin = match request {
            LocalDaemonRequest::BeginAppInstall(value) => Some((
                &value.session_id,
                &value.upload_handle,
                &value.expected_package_digest,
                None,
            )),
            LocalDaemonRequest::BeginAppUpdate(value) => {
                let Some(expected) = value
                    .expected_generation
                    .parse::<u64>()
                    .ok()
                    .filter(|generation| *generation > 0)
                    .filter(|_| identity(&value.installation_id))
                else {
                    return Some(failed(AppRequestErrorCode::InvalidRequest));
                };
                Some((
                    &value.session_id,
                    &value.upload_handle,
                    &value.expected_package_digest,
                    Some(UpdateTarget {
                        installation_id: value.installation_id.clone(),
                        expected_generation: expected,
                    }),
                ))
            }
            _ => None,
        };
        let source = match request {
            LocalDaemonRequest::BeginAppInstall(value) => value.source,
            LocalDaemonRequest::BeginAppUpdate(value) => value.source,
            _ => Default::default(),
        };
        let begin = match begin {
            Some((session, upload, digest, update)) => {
                let roomless_library = session.is_empty()
                    && source
                        == chariox_app_runtime::installation::channel::AcquisitionSource::Library;
                if (!roomless_library && !identity(session))
                    || upload.len() != 71
                    || digest.len() != 71
                {
                    return Some(failed(AppRequestErrorCode::InvalidRequest));
                }
                if !roomless_library && !runtime.app_install_session_member(session, &owner) {
                    return Some(failed(AppRequestErrorCode::Unauthorized));
                }
                Some((
                    InstallInput {
                        source,
                        expected_upload_digest: (source == chariox_app_runtime::installation::channel::AcquisitionSource::DevPush).then(|| digest.clone()),
                        session_id: session.clone(),
                        upload_handle: upload.clone(),
                        update,
                        deployment: None,
                        // A file or a dev push is always decided by the approval rule.
                        asks_owner: consent == InstallConsent::AskOwner
                            && source
                                == chariox_app_runtime::installation::channel::AcquisitionSource::Library,
                        owner_turn_consent: match consent {
                            InstallConsent::OwnerTurn(consent) => Some(consent),
                            InstallConsent::Request | InstallConsent::AskOwner => None,
                        },
                    },
                    digest.clone(),
                ))
            }
            None => None,
        };
        let key = (owner.clone(), request_id.clone());
        if matches!(request, LocalDaemonRequest::CancelAppInstallOperation(_)) {
            self.cancel_admission(&key);
        }
        let permit = match self.0.shared.admission.clone().try_acquire_owned() {
            Ok(p) => p,
            Err(_) => return Some(failed(AppRequestErrorCode::Busy)),
        };
        let store = self.0.shared.store.clone();
        let request = request.clone();
        let request_id = request_id.clone();
        let stopped = self.0.stopped.clone();
        // The fixed deadline starts before queueing, and captures no owner cycle.
        // An admitted cancellation must finish its negative durable write during
        // shutdown; otherwise recovery could restart the operation it cancelled.
        let cancelling = matches!(request, LocalDaemonRequest::CancelAppInstallOperation(_));
        let budget = AppOperationBudget::from_supervisor(move || {
            !cancelling && stopped.load(Ordering::Acquire)
        });
        #[cfg(any(test, feature = "test-support"))]
        let budget = match self.0.request_checkpoint.lock().unwrap().clone() {
            Some(observe) => budget.fixture_observe_checks(observe),
            None => budget,
        };
        let (response, receiver) = oneshot::channel();
        {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.0.stopped.load(Ordering::Acquire) {
                return Some(failed(AppRequestErrorCode::StorageUnavailable));
            }
            while state.requests.try_join_next().is_some() {}
            if state.requests.len() >= JOBS {
                return Some(failed(AppRequestErrorCode::Busy));
            }
            state.requests.spawn_blocking(move || {
                let _permit = permit;
                let value = (|| match request {
                    LocalDaemonRequest::BeginAppInstall(_)
                    | LocalDaemonRequest::BeginAppUpdate(_) => {
                        let (input, digest) = begin.ok_or(InstallOperationError::Invalid)?;
                        store
                            .reserve_app_install(&owner, &request_id, input, &digest, budget)
                            .map(|value| (value, None))
                    }
                    LocalDaemonRequest::GetAppInstallOperation(_) => store
                        .replay_public_app_install(&owner, &request_id, budget)
                        .map(|value| (value, None)),
                    LocalDaemonRequest::CancelAppInstallOperation(_) => {
                        let current = store.first_app_install_status(&owner, &request_id)?;
                        let close = current
                            .input
                            .as_ref()
                            .zip(current.interaction_id.as_ref())
                            .map(|(input, id)| (input.session_id.clone(), id.clone()));
                        store
                            .cancel_app_install_as_asked(&owner, &request_id, budget)
                            .map(|value| (value, close))
                    }
                    _ => Err(InstallOperationError::Invalid),
                })();
                let _ = response.send(value);
            });
        }
        let result = receiver.await;
        Some(match result {
            Ok(Ok((operation, close))) => {
                if operation.phase == InstallPhase::Cancelled {
                    self.cancelled(key, operation.review.is_some());
                } else if matches!(
                    operation.phase,
                    InstallPhase::Preparing
                        | InstallPhase::AwaitingApproval
                        | InstallPhase::Starting
                ) {
                    self.notify(key);
                }
                if let Some((session, id)) = close {
                    let _ = runtime.timeout_runtime_interaction(&session, &id).await;
                }
                projection(operation)
            }
            Ok(Err(error)) => failed(code(error)),
            Err(_) => failed(AppRequestErrorCode::StorageUnavailable),
        })
    }

    /// Takes back a question nobody has answered, because a newer release of the App takes its place.
    /// The next pass closes its card.
    pub(crate) async fn withdraw_question(
        &self,
        owner: &str,
        request_id: &str,
    ) -> Result<(), InstallOperationError> {
        self.cancel_admission(&(owner.to_owned(), request_id.to_owned()));
        let store = self.0.shared.store.clone();
        let (owner, request_id) = (owner.to_owned(), request_id.to_owned());
        let budget = AppOperationBudget::from_supervisor(|| false);
        tokio::task::spawn_blocking(move || {
            store.cancel_first_app_install(&owner, &request_id, budget)
        })
        .await
        .map_err(|_| InstallOperationError::Storage)??;
        Ok(())
    }

    /// Cancels an in-flight install or update through the same durable-cancel,
    /// interaction-withdrawal, and staged-worker cleanup path as `CancelAppInstallOperation`.
    pub(crate) async fn cancel_operation(
        &self,
        runtime: &KernelRuntimeState,
        owner: &str,
        request_id: &str,
    ) -> Result<InstallOperation, InstallOperationError> {
        let key = (owner.to_owned(), request_id.to_owned());
        self.cancel_admission(&key);
        let store = self.0.shared.store.clone();
        let owner_owned = owner.to_owned();
        let req_owned = request_id.to_owned();
        let budget = AppOperationBudget::from_supervisor(|| false);
        let (operation, close) = tokio::task::spawn_blocking(move || {
            let current = store.first_app_install_status(&owner_owned, &req_owned)?;
            let close = current
                .input
                .as_ref()
                .zip(current.interaction_id.as_ref())
                .map(|(input, id)| (input.session_id.clone(), id.clone()));
            let cancelled = store.cancel_first_app_install(&owner_owned, &req_owned, budget)?;
            Ok::<_, InstallOperationError>((cancelled, close))
        })
        .await
        .map_err(|_| InstallOperationError::Storage)??;
        if operation.phase == InstallPhase::Cancelled {
            self.cancelled(key, operation.review.is_some());
        }
        if let Some((session, id)) = close {
            let _ = runtime.timeout_runtime_interaction(&session, &id).await;
        }
        Ok(operation)
    }
}

impl AppInstallControl {
    /// Protocol 367: begins a deployment copy's install of a release in the
    /// local release store, tagged with its deployment. The owner's consent
    /// `consent` (an interaction of `PrepareDeploymentApps`) approves it only
    /// for a consented release whose capabilities the owner approved before;
    /// otherwise the owner is asked as for any install. `update` moves the
    /// deployment's own copy to another release (P1.20).
    pub async fn begin_deployment_install(
        &self,
        owner: &str,
        request_id: &str,
        session_id: &str,
        deployment: DeploymentInstall,
        update: Option<UpdateTarget>,
        package_digest: &str,
    ) -> Result<InstallOperation, InstallOperationError> {
        let store = self.0.shared.store.clone();
        let input = InstallInput {
            source: Default::default(),
            expected_upload_digest: None,
            session_id: session_id.into(),
            upload_handle: String::new(),
            update,
            deployment: Some(deployment),
            owner_turn_consent: None,
            asks_owner: false,
        };
        let (reserve_owner, reserve_request, digest) = (
            owner.to_owned(),
            request_id.to_owned(),
            package_digest.to_owned(),
        );
        let operation = tokio::task::spawn_blocking(move || {
            store.reserve_app_install(
                &reserve_owner,
                &reserve_request,
                input,
                &digest,
                AppOperationBudget::from_supervisor(|| false),
            )
        })
        .await
        .map_err(|_| InstallOperationError::CommitUnknown)??;
        self.notify((owner.to_owned(), request_id.to_owned()));
        Ok(operation)
    }
}
