// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! One request an admitted origin sends to another kernel, with its audit. The Unix
//! socket door and the agents' reach tools both end here.
use super::{ledger, GatewayError, Origin};
use crate::local::LocalDaemonRequest;
use crate::runtime::router::CommandRouter;
use serde_json::Value;

pub(crate) async fn forward_audited(
    router: &CommandRouter,
    origin: &Origin,
    follow_origin: &Origin,
    command_id: &str,
    kernel: &str,
    request: &LocalDaemonRequest,
) -> Result<Value, GatewayError> {
    if crate::runtime::state::is_outside_event_request(request) {
        return Err(GatewayError::Remote {
            name: kernel.into(),
            code: "events_local_only".into(),
            message: "event requests run on your local kernel; use chariox events subscribe --kernel NAME to follow another kernel".into(),
            retryable: false,
        });
    }
    let started = std::time::Instant::now();
    let gateway = router.kernel_gateway();
    let caller = origin;
    let kernel_id = gateway
        .directory
        .known_kernel_id(kernel)
        .unwrap_or_else(|| kernel.to_owned());
    let origin = &Origin {
        grant_id: router.runtime_state().forwarding_identity(
            &caller.grant_id,
            &kernel_id,
            command_id,
            request,
        ),
        harness: caller.harness.clone(),
    };
    // A text's receipt is read under the window it was sent under, which may have ended since. The
    // caller's own access is what must be live.
    if matches!(request, LocalDaemonRequest::GetGatewayCommandStatus(_))
        && origin.grant_id != caller.grant_id
    {
        return tokio::select! {
            answered = gateway.forward_receipt_read(kernel, caller, origin, command_id, request) => answered,
            error = gateway.until_local_access_ended(kernel, caller) => Err(error),
        };
    }
    if matches!(request, LocalDaemonRequest::RequestKernelSudo(_))
        || matches!(request, LocalDaemonRequest::RunCommand(command) if matches!(command.operation, crate::local::RunCommandOperation::ExecOpen { .. }))
    {
        gateway.watch_requester_grant(kernel, origin);
    }
    let forwarded = gateway.forward(
        kernel,
        origin,
        command_id,
        request,
        ledger::deadline_for(request),
    );
    // A wait that outlasts local access revocation or the owner revoking the gateway ends at once.
    let mut answered = if ledger::is_long_wait(request) {
        tokio::select! {
            answered = forwarded => answered,
            error = gateway.until_unaccepted(kernel, origin) => Err(error),
            error = gateway.until_local_access_ended(kernel, origin) => Err(error),
        }
    } else {
        tokio::select! {
            answered = forwarded => answered,
            error = gateway.until_local_access_ended(kernel, origin) => Err(error),
        }
    };
    if matches!(request, LocalDaemonRequest::SteerActivePrompt(_))
        && matches!(answered, Err(GatewayError::RequestTimeout { .. }))
    {
        // The target reserves the forwarded command ID before delivering the steer.
        answered = Err(GatewayError::SteerUnconfirmed {
            command_id: command_id.to_owned(),
        });
    }
    if matches!(
        answered,
        Err(GatewayError::Offline { .. } | GatewayError::Unknown { .. })
    ) {
        let kernel_id = gateway
            .directory
            .known_kernel_id(kernel)
            .or_else(|| kernel.starts_with("kernel-").then(|| kernel.to_owned()));
        if let Some(kernel_id) = kernel_id {
            if crate::runtime::control_plane::kernel_was_released(
                &router.relay_config_snapshot(),
                &kernel_id,
            )
            .await
            {
                answered = Err(GatewayError::Released {
                    name: kernel.into(),
                });
            }
        }
    }
    // Authorization and audit keep the sudo identity; reach events belong to its live run.
    if let Ok(response) = &mut answered {
        // Row 2000: the other kernel takes this gateway for a terminal of the owner.
        if !caller
            .grant_id
            .starts_with(crate::runtime::state::reach::OWNER_GRANT_PREFIX)
        {
            forget_address_keys(response);
        }
        gateway.note_forwarded(kernel, origin, request, response);
        if matches!(request, LocalDaemonRequest::Call(_)) {
            // A name is known by its id at the latest once that machine has answered.
            let there = gateway
                .directory
                .known_kernel_id(kernel)
                .unwrap_or_else(|| kernel_id.clone());
            router
                .runtime_state()
                .show_calls_read_there(&caller.grant_id, &there, response);
        }
        gateway
            .follow_forwarded(follow_origin, kernel, request, response)
            .await;
    }
    if !ledger::is_repeatable(request) {
        router.runtime_state().audit_gateway_forward(
            &origin.grant_id,
            kernel,
            &ledger::variant_name(request),
            answered
                .as_ref()
                .map_or_else(|failure| failure.code(), |_| "ok"),
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        );
    }
    answered
}

/// An agent gets no key of an HTTP trigger's address, on whichever kernel the trigger is.
fn forget_address_keys(answer: &mut Value) {
    match answer {
        Value::Object(fields) => {
            for (name, value) in fields {
                match value {
                    Value::String(key) if name == "ingress_id" => key.clear(),
                    value => forget_address_keys(value),
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(forget_address_keys),
        _ => {}
    }
}

/// The caller owns a forwarded command's retry identity: one retry with the same command id,
/// which the target's ledger answers instead of running the command again.
pub(crate) async fn forward_with_retry<F, Fut>(
    command_id: String,
    mut forward: F,
) -> Result<serde_json::Value, GatewayError>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<serde_json::Value, GatewayError>>,
{
    match forward(command_id.clone()).await {
        Err(error) if matches!(error.code(), "kernel_request_timeout" | "kernel_connection_lost") => {
            match forward(command_id).await {
                Ok(value) => Ok(value),
                Err(_) => Err(GatewayError::Remote {
                    name: "remote kernel".into(),
                    code: "kernel_outcome_unknown".into(),
                    message: "The kernel may have completed this request, but its reply could not be recovered with the original command ID. Read GetGatewayCommandStatus with the original command ID before starting another operation.".into(),
                    retryable: false,
                }),
            }
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn row2000_a_forwarded_answer_loses_every_key_and_nothing_else() {
        let mut answer = serde_json::json!({"GatewayFanOut": {"results": [{"response": {
            "SessionState": {"session": {"agent_triggers": [
                {"id": "t", "source": {"kind": "http", "ingress_id": "secret-key", "port": 7}},
            ]}},
        }}]}});
        super::forget_address_keys(&mut answer);
        assert_eq!(
            answer,
            serde_json::json!({"GatewayFanOut": {"results": [{"response": {
                "SessionState": {"session": {"agent_triggers": [
                    {"id": "t", "source": {"kind": "http", "ingress_id": "", "port": 7}},
                ]}},
            }}]}})
        );
    }
}
