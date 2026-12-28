// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::local::{
    deployment_credential_enrollment_interaction_id, LocalDaemonRequest,
    DEPLOYMENT_CREDENTIAL_ENROLLMENT_SERVICE_SUBJECT_PREFIX,
};
use crate::runtime::command::{KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::runtime::projection::SessionStateProjectionStore;
use crate::runtime::state::KernelRuntimeState;
use crate::session::DEFAULT_LOCAL_USER_ID;

pub mod scope;
use scope::{request_session_scope, SessionMembershipScope};

pub fn command_session_user_id(command: &KernelCommand) -> Option<String> {
    match command.caller.caller_kind {
        KernelCallerKind::LocalClient | KernelCallerKind::Metaagent => command
            .caller
            .user_id
            .clone()
            .or_else(|| Some(DEFAULT_LOCAL_USER_ID.to_string())),
        KernelCallerKind::RemoteClient
        | KernelCallerKind::RemoteKernel
        | KernelCallerKind::HostedService => command.caller.user_id.clone(),
    }
}

pub fn is_implicit_local_session_caller(command: &KernelCommand) -> bool {
    matches!(command.caller.caller_kind, KernelCallerKind::LocalClient)
        && command.caller.user_id.is_none()
}

pub async fn authorize_session_membership(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    command: &KernelCommand,
    request: &LocalDaemonRequest,
) -> Result<String, DaemonError> {
    if matches!(command.caller.caller_kind, KernelCallerKind::HostedService)
        && !hosted_service_request_is_authorized(command, request)
    {
        return Err(DaemonError::LocalTransport {
            operation: "authorize hosted service request",
            message: "hosted service identity is not authorized for this request".to_string(),
        });
    }
    if matches!(
        request,
        LocalDaemonRequest::CreateSession(_) | LocalDaemonRequest::JoinSessionInvite(_)
    ) {
        return Ok(
            command_session_user_id(command).unwrap_or_else(|| DEFAULT_LOCAL_USER_ID.to_string())
        );
    }

    let Some(scope) = request_session_scope(request) else {
        return Ok(
            command_session_user_id(command).unwrap_or_else(|| DEFAULT_LOCAL_USER_ID.to_string())
        );
    };
    // A local terminal without a user skips room membership, never the backing-session policy.
    let implicit_local = is_implicit_local_session_caller(command);
    let user_id = if implicit_local {
        DEFAULT_LOCAL_USER_ID.to_string()
    } else {
        command_session_user_id(command).ok_or_else(|| {
            DaemonError::MissingSessionCallerIdentity {
                operation: command.command_type.clone(),
            }
        })?
    };

    for session in scope_sessions(runtime_state, session_projection, scope).await? {
        ensure_not_leased_backing(runtime_state, &session).await?;
        if !implicit_local && !is_member(runtime_state, command, &session, &user_id) {
            return Err(DaemonError::SessionAccessDenied {
                session_id: session.id().to_string(),
                user_id,
            });
        }
    }
    Ok(user_id)
}

/// Whether the enrolled owner may be behind this caller. Only such a caller is taken for the
/// `local` member of a room that is older than the enrollment.
pub fn may_be_the_enrolled_owner(command: &KernelCommand) -> bool {
    command.is_terminal_caller() || command.is_sudo_command() || command.reach_caller_id().is_some()
}

/// The identity the addressed room stores for an admitted caller, for the projections that
/// show the room to its member (what that member may see). Ownership checks never use it:
/// they keep the authenticated identity and relate it to the owner with `acts_for_owner`.
pub fn request_room_member_user_id(
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    request: &LocalDaemonRequest,
    user_id: &str,
) -> String {
    if !may_be_the_enrolled_owner(command) {
        return user_id.to_string();
    }
    // A provider run carries no session scope of its own; it belongs to the room it ran in.
    if let LocalDaemonRequest::GetProviderRun(run_request) = request {
        return runtime_state
            .provider_run_session_id(&run_request.provider_run_id)
            .map_or_else(
                || user_id.to_string(),
                |session_id| runtime_state.room_member_user_id(&session_id, user_id),
            );
    }
    match request_session_scope(request) {
        Some(SessionMembershipScope::SessionId(session_id)) => {
            runtime_state.room_member_user_id(&session_id, user_id)
        }
        _ => user_id.to_string(),
    }
}

fn hosted_service_request_is_authorized(
    command: &KernelCommand,
    request: &LocalDaemonRequest,
) -> bool {
    if command.source != KernelCommandSource::RelayClient {
        return false;
    }
    match request {
        LocalDaemonRequest::RequestCredentialEnrollmentInteraction(_) => true,
        LocalDaemonRequest::RespondToInteraction(request) => {
            let Some(enrollment_id) = command
                .caller
                .caller_id
                .strip_prefix(DEPLOYMENT_CREDENTIAL_ENROLLMENT_SERVICE_SUBJECT_PREFIX)
                .filter(|enrollment_id| !enrollment_id.is_empty())
            else {
                return false;
            };
            request.choice_id == "cancel"
                && request.custom_reply.is_none()
                && request.interaction_id
                    == deployment_credential_enrollment_interaction_id(enrollment_id)
        }
        _ => false,
    }
}

/// Membership of the room as the caller's own identity, or as the room's `local` member when the
/// caller is the enrolled owner's terminal, an admitted sudo command or reach caller.
fn is_member(
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    session: &crate::session::RuntimeSession,
    user_id: &str,
) -> bool {
    // Sudo and reach admission recheck the live caller before this membership check.
    if command.is_terminal_caller()
        || command.is_sudo_command()
        || command.reach_caller_id().is_some()
    {
        runtime_state.is_room_member(session, user_id)
    } else {
        session.has_member(user_id)
    }
}

/// The home kernel is the session authority for a leased agent, so clients never reach its
/// backing session on the worker. The same hidden flag that keeps the session out of lists marks it.
async fn ensure_not_leased_backing(
    runtime_state: &KernelRuntimeState,
    session: &crate::session::RuntimeSession,
) -> Result<(), DaemonError> {
    if !session.is_hidden() {
        return Ok(());
    }
    let session_id = session.id().to_string();
    let backing_session_id = session_id.clone();
    let home_session_id = runtime_state
        .with_app_side_effect(move |app| {
            crate::app::RemoteLeaseRuntime::new(app)
                .leased_backing_home_session(&backing_session_id)
        })
        .await;
    match home_session_id {
        Some(home_session_id) => Err(DaemonError::LeasedBackingSessionRefused {
            session_id,
            home_session_id,
        }),
        None => Ok(()),
    }
}

async fn session_by_id(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    session_id: &str,
) -> Result<crate::session::RuntimeSession, DaemonError> {
    match session_projection.get(session_id) {
        Some(session) => Ok(session),
        None => runtime_state.session_snapshot(session_id).await,
    }
}

/// The sessions a request addresses, in the order the caller named them.
async fn scope_sessions(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    scope: SessionMembershipScope,
) -> Result<Vec<crate::session::RuntimeSession>, DaemonError> {
    let session_ids = match scope {
        SessionMembershipScope::AllSessions => Vec::new(),
        SessionMembershipScope::SessionId(session_id) => vec![session_id],
        SessionMembershipScope::SessionIds(session_ids) => session_ids,
        SessionMembershipScope::SessionRef {
            session_ref,
            workspace_id,
        } => {
            return Ok(vec![
                resolve_session_for_membership(
                    runtime_state,
                    session_projection,
                    &session_ref,
                    workspace_id.as_deref(),
                )
                .await?,
            ]);
        }
        SessionMembershipScope::DeleteSessionRef {
            session_ref,
            workspace_id,
        } => {
            let session_id = runtime_state
                .resolve_session_ref_id_for_delete(&session_ref, workspace_id.as_deref())
                .await?;
            let session = match session_by_id(runtime_state, session_projection, &session_id).await
            {
                Ok(session) => session,
                Err(DaemonError::SessionNotFound { .. }) => {
                    // Row 2594: allow deleting an already-deleted conversation again by ID ONLY
                    // when durable state holds a positive `session.deleted` mark for it.
                    if let Some((tombstone, _)) = runtime_state
                        .owned
                        .durable_state_store
                        .deleted_session_tombstone(&session_id)?
                    {
                        tombstone
                    } else {
                        return Err(DaemonError::SessionNotFound { session_id });
                    }
                }
                Err(error) => return Err(error),
            };
            return Ok(vec![session]);
        }
        SessionMembershipScope::AttachmentId(attachment_id) => {
            vec![runtime_state.attachment_session_id(&attachment_id).await?]
        }
    };
    let mut sessions = Vec::with_capacity(session_ids.len());
    for session_id in session_ids {
        sessions.push(session_by_id(runtime_state, session_projection, &session_id).await?);
    }
    Ok(sessions)
}

async fn resolve_session_for_membership(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    session_ref: &str,
    workspace_id: Option<&str>,
) -> Result<crate::session::RuntimeSession, DaemonError> {
    if let Some(session) = session_projection.resolve_session_ref(session_ref, workspace_id) {
        return Ok(session);
    }
    let session_id = runtime_state
        .resolve_session_ref_id(session_ref, workspace_id)
        .await?;
    runtime_state.session_snapshot(&session_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::local::ListSessionsRequest;
    use crate::runtime::command::{KernelCaller, KernelCommandSource};

    #[test]
    fn local_client_session_identity_falls_back_to_default_user() {
        let request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
        let command = KernelCommand::from_local_request("cmd", None, None, &request);

        assert!(is_implicit_local_session_caller(&command));
        assert_eq!(
            command_session_user_id(&command).as_deref(),
            Some(DEFAULT_LOCAL_USER_ID)
        );
    }

    #[test]
    fn remote_client_session_identity_requires_user_id() {
        let request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
        let caller = KernelCaller::for_source(&KernelCommandSource::RelayClient);
        let command = KernelCommand::from_local_request_with_caller(
            "cmd",
            KernelCommandSource::RelayClient,
            caller,
            None,
            None,
            &request,
        );

        assert!(!is_implicit_local_session_caller(&command));
        assert_eq!(command_session_user_id(&command), None);
    }
}
