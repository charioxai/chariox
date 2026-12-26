//! Row 2091: the connection of a stranger who opened an agent's public address. Its ticket has the
//! kind `Visitor`; it is told apart here, before any caller exists that could stand for the owner.
use chariox_relay::auth::RelaySubjectKind;
use chariox_relay::protocol::{EncryptedRelayPayload, RelayCallerIdentity, RelayError};
use serde_json::Value;

use crate::local::LocalDaemonRequest;
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::runtime::state::agent_trigger_public::PublicAddress;

use super::request_errors::relay_error;
use super::sender_identity::require_bound_visitor_sender;

pub(super) fn is_visitor(identity: Option<&RelayCallerIdentity>) -> bool {
    identity.is_some_and(|identity| identity.subject_kind == RelaySubjectKind::Visitor)
}

fn refused() -> RelayError {
    relay_error(
        "authorization_denied",
        "a visitor of an agent's address cannot do this",
        false,
    )
}

/// What a frame other than a request gets: a visitor listens to nothing on this kernel.
pub(super) fn refuse_listening(identity: Option<&RelayCallerIdentity>) -> Result<(), RelayError> {
    if is_visitor(identity) {
        Err(refused())
    } else {
        Ok(())
    }
}

/// The address and the browser key of a visitor's request, when the ticket is valid for its sender
/// and the request is one the visitor's page sends. `None` is every other message: pairing, a direct
/// connection, an imported browser, a request on somebody's behalf.
pub(super) fn admit(
    identity: &RelayCallerIdentity,
    encrypted_request: &EncryptedRelayPayload,
    request: Option<&LocalDaemonRequest>,
) -> Result<(PublicAddress, String), RelayError> {
    require_bound_visitor_sender(identity, encrypted_request)?;
    if identity.user_id.is_some() {
        return Err(refused());
    }
    let address = PublicAddress::from_ticket_subject(&identity.subject).ok_or_else(refused)?;
    if !request.is_some_and(|request| address.takes(request)) {
        return Err(refused());
    }
    let browser = identity.public_key_thumbprint.clone().ok_or_else(refused)?;
    Ok((address, browser))
}

/// Serves an admitted request. It runs as the owner's, so that their open Room shows the message;
/// what may run and what goes back was decided for a stranger.
pub(super) async fn answer(
    router: &CommandRouter,
    identity: &RelayCallerIdentity,
    (address, browser): (PublicAddress, String),
    request: LocalDaemonRequest,
) -> Result<Value, RelayError> {
    // Cloud's tickets are for a kernel that is linked to that same Cloud account.
    if !router.takes_visitors_of_realm(&identity.realm_id) {
        return Err(refused());
    }
    let serve = |request: LocalDaemonRequest, owner: String| async move {
        let source = KernelCommandSource::DaemonBackground;
        let mut caller = KernelCaller::for_source(&source);
        caller.user_id = Some(owner);
        let command = KernelCommand::from_local_request_with_caller(
            format!("public-visitor-{}", uuid::Uuid::new_v4()),
            source,
            caller,
            None,
            None,
            &request,
        );
        router.dispatch(command, request).await
    };
    match router
        .runtime_state()
        .answer_public_visitor(&address, &browser, request, serve)
        .await
    {
        Ok(response) => {
            let mut response = serde_json::to_value(response).unwrap_or(Value::Null);
            crate::local::redact_client_response_value(&mut response);
            Ok(response)
        }
        // The reason can name a folder or an agent of the owner: it is written down here only.
        Err(error) => {
            crate::logging::info_with_fields(
                "daemon.relay_client",
                "a public visitor's request was not answered",
                serde_json::json!({ "error": error.to_string() }),
            );
            Err(relay_error(
                "visitor_request_refused",
                "this address could not answer; it may be closed or busy",
                false,
            ))
        }
    }
}

#[cfg(all(test, feature = "test-group-surface"))]
#[path = "trigger_visitor_tests.rs"]
mod tests;
