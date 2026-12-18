//! The `archived-rooms` room command (Row 1144), run by the service command executor. It executes
//! `ListArchivedSessions` and `RestoreSession` through the exact person `LocalDaemonRequest` path,
//! on this kernel or another kernel of the owner (`dispatch_owner_parity_request`).
use super::service_parity::{bad_args, require_non_empty};
use super::*;
use crate::error::DaemonError;
use crate::local::{ListArchivedSessionsRequest, LocalDaemonRequest, RestoreSessionRequest};
use crate::runtime::state::archived_rooms_tools::{ArchivedRoomsArgs, ARCHIVED_ROOMS};
use crate::runtime::state::reach::ReachCaller;

impl CommandRouter {
    pub(super) async fn archived_rooms_command(
        &self,
        reach: &ReachCaller,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let args: ArchivedRoomsArgs =
            serde_json::from_value(arguments).map_err(|e| bad_args(ARCHIVED_ROOMS, e))?;
        match args {
            ArchivedRoomsArgs::List { machine } => {
                let machine = machine.as_deref().map(str::trim).filter(|m| !m.is_empty());
                let response = self
                    .dispatch_owner_parity_request(
                        reach,
                        ARCHIVED_ROOMS,
                        machine,
                        LocalDaemonRequest::ListArchivedSessions(ListArchivedSessionsRequest),
                    )
                    .await?;
                Ok(serde_json::json!({
                    "rooms": reply_field(&response, "ArchivedSessionsListed", "sessions")?,
                    "machine": machine.unwrap_or("local"),
                }))
            }
            ArchivedRoomsArgs::Restore {
                session_id,
                machine,
            } => {
                let machine = machine.as_deref().map(str::trim).filter(|m| !m.is_empty());
                let session_id = require_non_empty(ARCHIVED_ROOMS, "session_id", Some(session_id))?;
                let response = self
                    .dispatch_owner_parity_request(
                        reach,
                        ARCHIVED_ROOMS,
                        machine,
                        LocalDaemonRequest::RestoreSession(RestoreSessionRequest { session_id }),
                    )
                    .await?;
                Ok(serde_json::json!({
                    "restored": true,
                    "session": reply_field(&response, "SessionRestored", "session")?,
                    "machine": machine.unwrap_or("local"),
                }))
            }
        }
    }
}

/// The one field the person's request answers with; any other reply is an error, never an empty result.
fn reply_field(
    response: &serde_json::Value,
    variant: &str,
    field: &str,
) -> Result<serde_json::Value, DaemonError> {
    response
        .get(variant)
        .and_then(|reply| reply.get(field))
        .cloned()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: ARCHIVED_ROOMS,
            message: format!("expected {variant}, the kernel answered {response}"),
        })
}
