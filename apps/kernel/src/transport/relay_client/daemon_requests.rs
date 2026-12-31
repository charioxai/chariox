// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Inbound browser/client relay request dispatch to the kernel command router.

use super::request_errors::map_relay_error;
#[cfg(test)]
mod app_tests;
#[cfg(test)]
pub(crate) use app_tests::{forwarded_answer, forwarded_answer_asked};
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod call_tests;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod collaborator_gate_tests;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod framed_plaintext_tests;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod older_assistant_tests;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod placement_tests;
mod prepare;
pub(super) mod request_limits;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod unpaged_reply_tests;
pub(super) use prepare::{prepare_daemon_request, PreparedDaemonRequest};
pub(super) mod renewal_refusals;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chariox_relay::protocol::{EncryptedRelayPayload, RelayCallerIdentity, RelayError};
use serde::Deserialize;
use serde_json::Value;

use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::command::{ForwardedAgent, KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::runtime_transport::command_cache::{
    request_is_cacheable, CommandFingerprint, CommandReservation, CommandResultCache,
};
use crate::transport::kernel_protocol::{
    map_kernel_error, BrowserImportRelayResponse, KernelOutgoingFrame, KernelTransportError,
};
use crate::transport::relay_crypto;

use super::request_errors::{relay_error, relay_request_kind};
use super::sender_identity::{
    is_browser_import_request, require_bound_client_sender, require_browser_import_sender,
    validate_bound_service_sender, validate_browser_import_sender,
};

const MAX_ACTIVE_BROWSER_IMPORT_DELIVERIES: usize = 32;
static ACTIVE_BROWSER_IMPORT_DELIVERIES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
struct BrowserImportDeliveryGuard;
impl Drop for BrowserImportDeliveryGuard {
    fn drop(&mut self) {
        ACTIVE_BROWSER_IMPORT_DELIVERIES.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone)]
pub(super) struct RelayRequestOutcome {
    pub(super) display_event: Option<(String, u64, EncryptedRelayPayload)>,
    pub(super) encrypted_response: Option<EncryptedRelayPayload>,
    pub(super) error: Option<RelayError>,
}

#[cfg(test)]
pub(super) async fn handle_daemon_request(
    router: &CommandRouter,
    command_sequence: &AtomicU64,
    caller_identity: Option<RelayCallerIdentity>,
    encrypted_request: EncryptedRelayPayload,
    command_result_cache: &Arc<CommandResultCache>,
    display_subscriptions: &super::subscriptions::RelaySubscriptionTasks,
    local_browser: Option<&Arc<super::LocalBrowserDirect>>,
) -> RelayRequestOutcome {
    match prepare_daemon_request(router, caller_identity, encrypted_request) {
        Ok(prepared) => {
            handle_prepared_daemon_request(
                router,
                command_sequence,
                prepared,
                command_result_cache,
                display_subscriptions,
                local_browser,
                false,
            )
            .await
        }
        Err(outcome) => *outcome,
    }
}

/// A successful relay request is logged only when it took this long; failures always are.
const RELAY_SLOW_REQUEST_LOG_MS: u64 = 500;

pub(super) async fn handle_prepared_daemon_request(
    router: &CommandRouter,
    command_sequence: &AtomicU64,
    prepared: PreparedDaemonRequest,
    command_result_cache: &Arc<CommandResultCache>,
    display_subscriptions: &super::subscriptions::RelaySubscriptionTasks,
    local_browser: Option<&Arc<super::LocalBrowserDirect>>,
    same_computer: bool,
) -> RelayRequestOutcome {
    let received_at_ms = crate::session::unix_epoch_ms();
    let PreparedDaemonRequest {
        message,
        client_public_key,
        daemon_private_key,
        caller_identity,
        encrypted_request,
        request_memory: _request_memory,
        framed,
    } = prepared;
    let (request_kind, command_id, bind_import_response, result) = match message {
        ParsedRelayClientMessage::Request(request) => {
            if let Err(error) = validate_cli_relay_sender_key(&request.request, &client_public_key)
            {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(error),
                };
            }
            if let Err(error) = validate_browser_import_sender(
                &request.request,
                caller_identity.as_ref(),
                &encrypted_request,
            ) {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(error),
                };
            }
            let caller = if router.self_host_terminal_pairing_required() {
                if matches!(&request.request, LocalDaemonRequest::JoinTerminalPairingLink(join) if join.public_key_thumbprint.is_some())
                {
                    KernelCaller::for_relay_request(caller_identity)
                } else {
                    let grant = match router.admit_self_host_terminal(
                        &client_public_key,
                        caller_identity
                            .as_ref()
                            .filter(|identity| identity.public_key_thumbprint.is_some())
                            .map(|identity| identity.subject.as_str()),
                    ) {
                        Ok(Some(grant)) => grant,
                        _ => {
                            return RelayRequestOutcome {
                                display_event: None,
                                encrypted_response: None,
                                error: Some(relay_error(
                                    "authorization_denied",
                                    "terminal key is unpaired or revoked",
                                    false,
                                )),
                            }
                        }
                    };
                    KernelCaller::from_paired_terminal(
                        grant,
                        router.self_host_terminal_owner_user_id(),
                    )
                }
            } else {
                KernelCaller::for_relay_request(caller_identity)
            };
            // MP-08/MP-10: protocol 491 acknowledgements stay in the relay
            // layer: they only gate this sender's own push pump and renew
            // its delivery lease; the pump's frames take the admitted path.
            if let LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
                command:
                    crate::local::KernelBrowserCommand::DisplayAck {
                        subscription_id,
                        generation,
                        sequence,
                        lost,
                        held_ms,
                        paused,
                    },
            }) = &request.request
            {
                let status = super::browser_display::acknowledge(
                    display_subscriptions,
                    subscription_id,
                    &client_public_key,
                    super::browser_display::AckReport {
                        generation: *generation,
                        sequence: *sequence,
                        lost: *lost,
                        held_ms: *held_ms,
                        paused: *paused,
                    },
                )
                .await;
                return display_ack_outcome(status, &daemon_private_key, &client_public_key);
            }
            let poll = match &request.request {
                LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
                    command:
                        crate::local::KernelBrowserCommand::DisplayNext {
                            subscription_id, ..
                        },
                }) => Some(subscription_id.clone()),
                _ => None,
            };
            // Only another kernel's gateway speaks for an agent. A browser that a phone signed in
            // must not hide its own name behind one (row 1926).
            if request.on_behalf_of.is_some() && caller.let_in_by_phone() {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "authorization_denied",
                        "a browser that a phone signed in cannot act for an agent; send the request as the browser itself",
                        false,
                    )),
                };
            }
            // A gateway of another kernel is listed with the paired clients; once the owner
            // revoked it here, its key gets nothing, whether or not it names its origin.
            let origin = request.on_behalf_of.as_ref().map(|c| {
                crate::runtime::kernel_gateway::origins::Named {
                    kernel: c.origin_kernel.as_str(),
                    name: c.origin_name.as_deref(),
                    harness: c.harness.as_str(),
                }
            });
            match router
                .kernel_gateway()
                .admit_origin(&client_public_key, origin)
            {
                Ok(true) => {}
                // The one request a revoked gateway may still make: to be paired again with a
                // link the owner made for it (the executor lifts the revocation).
                Ok(false)
                    if matches!(
                        request.request,
                        LocalDaemonRequest::JoinTerminalPairingLink(_)
                    ) => {}
                Ok(false) => {
                    return RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "authorization_denied",
                            "this machine's owner revoked that gateway (unpaired or revoked)",
                            false,
                        )),
                    }
                }
                // An unreadable list must not lock the owner out of their own kernel: only a
                // gateway, which names its origin, is refused until the list can be read.
                Err(error) if origin.is_none() => {
                    tracing::warn!(%error, "gateway origins unreadable; admitting a request that names no origin");
                }
                Err(error) => {
                    return RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "gateway_origins_unavailable",
                            &error.to_string(),
                            true,
                        )),
                    }
                }
            }
            if let Some(answered) = super::ui_surface::answer(router, &caller, &request.request) {
                let outcome = if router.is_device_screen_locked(&caller, same_computer) {
                    Err(relay_error(
                        "device_locked",
                        router.runtime_state().device_services().locked_message(),
                        false,
                    ))
                } else {
                    answered
                };
                return kernel_resources_outcome(outcome, &daemon_private_key, &client_public_key);
            }
            if let LocalDaemonRequest::WatchKernelResources(watch) = &request.request {
                let watched = super::kernel_resources::watch(
                    display_subscriptions,
                    caller,
                    same_computer,
                    watch.clone(),
                )
                .await;
                return kernel_resources_outcome(watched, &daemon_private_key, &client_public_key);
            }
            let request_kind = relay_request_kind(&request.request);
            let bind_import_response = is_browser_import_request(&request.request);
            let mut result = match request.on_behalf_of {
                Some(on_behalf_of) => {
                    dispatch_on_behalf_of(
                        router,
                        command_sequence,
                        caller,
                        request.request,
                        request.command_id.clone(),
                        &on_behalf_of,
                        &client_public_key,
                    )
                    .await
                }
                None => {
                    dispatch_relay_client_request(
                        router,
                        command_sequence,
                        caller,
                        request.request,
                        request.command_id.clone(),
                        command_result_cache,
                        same_computer,
                    )
                    .await
                }
            };
            if let Some(id) = poll {
                if matches!(&result, RelayDispatchOutcome::Response(_))
                    && !super::browser_display::refresh_admitted_display_poll(
                        display_subscriptions,
                        &id,
                        &client_public_key,
                    )
                    .await
                {
                    result = RelayDispatchOutcome::RelayError(relay_error("display_subscription_required", "MD-DISPLAY: register a fresh display subscription with the same sender identity", false));
                }
            }
            (
                request_kind,
                request.command_id,
                bind_import_response,
                result,
            )
        }
        ParsedRelayClientMessage::BrowserImportDelivery(request) => {
            if router
                .admit_self_host_terminal(
                    &client_public_key,
                    caller_identity
                        .as_ref()
                        .filter(|identity| identity.public_key_thumbprint.is_some())
                        .map(|identity| identity.subject.as_str()),
                )
                .is_err()
            {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "authorization_denied",
                        "terminal key is unpaired or revoked",
                        false,
                    )),
                };
            }
            if ACTIVE_BROWSER_IMPORT_DELIVERIES
                .try_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                    (active < MAX_ACTIVE_BROWSER_IMPORT_DELIVERIES).then_some(active + 1)
                })
                .is_err()
            {
                return RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: None,
                    error: Some(relay_error(
                        "browser_import_busy",
                        "browser import capacity is exhausted",
                        true,
                    )),
                };
            }
            let _delivery_guard = BrowserImportDeliveryGuard;
            let identity =
                match require_browser_import_sender(caller_identity.as_ref(), &encrypted_request) {
                    Ok(identity) => identity.clone(),
                    Err(error) => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(error),
                        }
                    }
                };
            let command_id = format!(
                "browser-import-delivery-{}-{}",
                crate::session::unix_epoch_ms(),
                command_sequence.fetch_add(1, Ordering::Relaxed)
            );
            let selection = request.selection.clone();
            let metadata_request = LocalDaemonRequest::AuthorizeBrowserImportSource(
                crate::local::BrowserImportSourceRequest {
                    request_id: request.request_id.clone(),
                    selection,
                },
            );
            let command = KernelCommand::from_local_request_with_caller(
                command_id.clone(),
                KernelCommandSource::RelayClient,
                KernelCaller::from_relay_identity(identity),
                None,
                None,
                &metadata_request,
            );
            let result = router
                .runtime_state()
                .execute_browser_import_delivery(&command, request)
                .await
                .map(|results| {
                    RelayDispatchOutcome::Response(serde_json::json!({
                        "BrowserImportDelivered": {"results": results}
                    }))
                })
                .unwrap_or_else(|_| {
                    RelayDispatchOutcome::RelayError(relay_error(
                        "browser_import_failed",
                        "browser import failed or requires recovery",
                        false,
                    ))
                });
            ("browser_import_delivery", Some(command_id), true, result)
        }
        ParsedRelayClientMessage::LocalTerminalRenew(request) => {
            let result = require_bound_client_sender(
                caller_identity.as_ref(),
                &encrypted_request,
                "local terminal lease renewal",
            )
            .and_then(|identity| match local_browser {
                Some(direct) => {
                    direct.renew_terminal_lease(identity, &request.grant, request.sequence)
                }
                None => Err(relay_error(
                    "local_browser_unavailable",
                    "local terminal lease renewal requires the relay",
                    false,
                )),
            });
            let result = match result {
                Ok(response) => RelayDispatchOutcome::Response(response),
                Err(error) => {
                    renewal_refusals::log(&error);
                    RelayDispatchOutcome::RelayError(error)
                }
            };
            ("local_terminal_renew", None, false, result)
        }
        ParsedRelayClientMessage::LocalTerminalConnect(LocalTerminalConnectRequest { offer }) => {
            let identity = match require_bound_client_sender(
                caller_identity.as_ref(),
                &encrypted_request,
                "local terminal connect",
            ) {
                Ok(identity) => identity,
                Err(error) => {
                    return RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(error),
                    }
                }
            };
            let result = match local_browser {
                Some(direct) => match offer.as_deref() {
                    Some(offer) => direct.issue_terminal_rtc_grant(identity, offer).await,
                    None => direct.issue_terminal_grant(identity).await,
                },
                None => Err(relay_error(
                    "local_browser_unavailable",
                    "local terminal connect is only issued over the relay",
                    false,
                )),
            };
            let result = match result {
                Ok(response) => RelayDispatchOutcome::Response(response),
                Err(error) => RelayDispatchOutcome::RelayError(error),
            };
            ("local_terminal_connect", None, false, result)
        }
        ParsedRelayClientMessage::LocalBrowserRenew(request) => {
            let result = require_bound_client_sender(
                caller_identity.as_ref(),
                &encrypted_request,
                "local browser lease renewal",
            )
            .and_then(|identity| match local_browser {
                Some(direct) => direct.renew_lease(identity, &request.grant, request.sequence),
                None => Err(relay_error(
                    "local_browser_unavailable",
                    "local browser lease renewal requires the relay",
                    false,
                )),
            });
            let result = match result {
                Ok(response) => RelayDispatchOutcome::Response(response),
                Err(error) => {
                    renewal_refusals::log(&error);
                    RelayDispatchOutcome::RelayError(error)
                }
            };
            ("local_browser_renew", None, false, result)
        }
        ParsedRelayClientMessage::LocalBrowserConnect(LocalBrowserConnectRequest { offer }) => {
            let identity = match require_bound_client_sender(
                caller_identity.as_ref(),
                &encrypted_request,
                "local browser connect",
            ) {
                Ok(identity) => identity,
                Err(error) => {
                    return RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(error),
                    }
                }
            };
            // Only the relay carrier mints grants: a direct session cannot
            // extend itself beyond the relay-verified identity that admitted it.
            let result = match local_browser {
                Some(local_browser) => match offer.as_deref() {
                    Some(offer) => local_browser.issue_rtc_grant(identity, offer).await,
                    None => local_browser.issue_grant(identity).await,
                },
                None => Err(relay_error(
                    "local_browser_unavailable",
                    "local browser connect is only issued over the relay",
                    false,
                )),
            };
            let result = match result {
                Ok(response) => RelayDispatchOutcome::Response(response),
                Err(error) => RelayDispatchOutcome::RelayError(error),
            };
            ("local_browser_connect", None, false, result)
        }
    };
    match result {
        RelayDispatchOutcome::Response(mut response) => {
            let display_at = std::time::Instant::now();
            let display_event = if let Some((id, sequence, event)) =
                crate::transport::kernel_browser_display::take_display_event(&mut response)
            {
                // MP-08/MP-10: protocol 466 binary display plaintext.
                match crate::transport::kernel_browser_display::encode_display_event(event)
                    .ok()
                    .and_then(|bytes| {
                        relay_crypto::encrypt_payload_for_peer(
                            &daemon_private_key,
                            &client_public_key,
                            &bytes,
                        )
                        .ok()
                    }) {
                    Some(payload) => Some((id, sequence, payload)),
                    None => {
                        return RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(relay_error(
                                "display_encode_failed",
                                "MD-DISPLAY: frame encryption failed",
                                false,
                            )),
                        }
                    }
                }
            } else {
                None
            };
            if display_event.is_some() {
                crate::transport::kernel_browser_display::timing(
                    "event_serialize_encrypt",
                    display_at,
                );
            }
            let serialized = if bind_import_response {
                serde_json::to_vec(&BrowserImportRelayResponse {
                    request_nonce: encrypted_request.nonce.clone(),
                    response,
                })
            } else {
                crate::transport::terminal_output_wire::encode_reply(&mut response)
            };
            let plaintext = match serialized {
                Ok(bytes) => bytes,
                Err(error) => {
                    return RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "relay_request_failed",
                            &format!("failed to serialize relay response: {error}"),
                            false,
                        )),
                    };
                }
            };
            seal_reply(
                plaintext,
                display_event,
                SealContext {
                    request_kind,
                    command_id: command_id.as_deref(),
                    received_at_ms,
                    daemon_private_key: &daemon_private_key,
                    client_public_key: &client_public_key,
                    framed,
                },
            )
        }
        RelayDispatchOutcome::RelayError(error) => {
            crate::logging::info_with_fields(
                "daemon.relay_client",
                "relay daemon request failed",
                serde_json::json!({
                    "request_kind": request_kind,
                    "command_id": command_id,
                    "code": error.code,
                }),
            );
            RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(error),
            }
        }
    }
}

/// A reply is never bigger than this once serialized; one that is would hold the relay (and the
/// client's link) for the whole answer, so the client is told to ask for it in pages.
pub(crate) const MAX_REPLY_BYTES: usize = 1024 * 1024;
/// The answers a caller cannot ask for in pages: a terminal snapshot, a captured image and an
/// answer of OpenCode's server to its own window have no offset, length or cursor, so refusing
/// them at the ceiling would leave no way to get them.
/// They travel as bounded chunks like any bulk reply and stay below what one transfer carries.
const UNPAGED_REPLY_KINDS: [&str; 3] = [
    "terminal.room.snapshot",
    "screenshot.capture",
    "native_provider.server",
];
const MAX_UNPAGED_REPLY_BYTES: usize = 24 * 1024 * 1024;
const REPLY_TOO_LARGE: &str =
    "the answer is larger than one relay reply; ask for it in pages (offset/length or the list's cursor)";

fn reply_ceiling(request_kind: &str) -> usize {
    if UNPAGED_REPLY_KINDS.contains(&request_kind) {
        MAX_UNPAGED_REPLY_BYTES
    } else {
        MAX_REPLY_BYTES
    }
}

struct SealContext<'a> {
    request_kind: &'static str,
    command_id: Option<&'a str>,
    received_at_ms: u64,
    daemon_private_key: &'a str,
    client_public_key: &'a str,
    /// The request was framed, so the answer's bytes travel as bytes.
    framed: bool,
}

/// Measures, bounds and encrypts the serialized answer to a request.
fn seal_reply(
    plaintext: Vec<u8>,
    display_event: Option<(String, u64, EncryptedRelayPayload)>,
    context: SealContext<'_>,
) -> RelayRequestOutcome {
    let SealContext {
        request_kind,
        command_id,
        received_at_ms,
        daemon_private_key,
        client_public_key,
        framed,
    } = context;
    crate::runtime::perf_timing::record_relay_request(
        request_kind,
        received_at_ms,
        plaintext.len(),
    );
    let ceiling = reply_ceiling(request_kind);
    if plaintext.len() > ceiling {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "relay reply over the ceiling was not sent",
            serde_json::json!({
                "request_kind": request_kind,
                "command_id": command_id,
                "byte_len": plaintext.len(),
                "ceiling_bytes": ceiling,
            }),
        );
        return RelayRequestOutcome {
            display_event: None,
            encrypted_response: None,
            error: Some(relay_error("reply_too_large", REPLY_TOO_LARGE, false)),
        };
    }
    let elapsed_ms = crate::session::unix_epoch_ms().saturating_sub(received_at_ms);
    if elapsed_ms >= RELAY_SLOW_REQUEST_LOG_MS {
        crate::logging::info_with_fields(
            "daemon.relay_client",
            "relay daemon request slow",
            serde_json::json!({
                "request_kind": request_kind,
                "command_id": command_id,
                "byte_len": plaintext.len(),
                "elapsed_ms": elapsed_ms,
            }),
        );
    }
    let plaintext = if framed && !plaintext.starts_with(b"CXT1") {
        crate::transport::framed_plaintext::frame(&plaintext)
    } else {
        plaintext
    };
    match relay_crypto::encrypt_payload_for_peer(daemon_private_key, client_public_key, &plaintext)
    {
        Ok(encrypted_response) => RelayRequestOutcome {
            display_event,
            encrypted_response: Some(encrypted_response),
            error: None,
        },
        Err(error) => RelayRequestOutcome {
            display_event: None,
            encrypted_response: None,
            error: Some(relay_error(
                "relay_request_failed",
                &format!("failed to encrypt relay response: {error}"),
                false,
            )),
        },
    }
}

fn display_ack_outcome(
    status: Option<&'static str>,
    daemon_private_key: &str,
    client_public_key: &str,
) -> RelayRequestOutcome {
    let Some(status) = status else {
        return RelayRequestOutcome {
            display_event: None,
            encrypted_response: None,
            error: Some(relay_error(
                "display_subscription_required",
                "MD-DISPLAY: register a fresh display subscription with the same sender identity",
                false,
            )),
        };
    };
    let response = crate::local::LocalDaemonResponse::KernelBrowser {
        result: serde_json::json!({"acknowledged":true,"push":status,"ack_timing":true}),
    };
    match serde_json::to_vec(&response).ok().and_then(|plaintext| {
        relay_crypto::encrypt_payload_for_peer(daemon_private_key, client_public_key, &plaintext)
            .ok()
    }) {
        Some(encrypted_response) => RelayRequestOutcome {
            display_event: None,
            encrypted_response: Some(encrypted_response),
            error: None,
        },
        None => RelayRequestOutcome {
            display_event: None,
            encrypted_response: None,
            error: Some(relay_error(
                "relay_request_failed",
                "failed to encrypt relay response",
                false,
            )),
        },
    }
}

fn kernel_resources_outcome(
    watched: Result<crate::local::LocalDaemonResponse, RelayError>,
    daemon_private_key: &str,
    client_public_key: &str,
) -> RelayRequestOutcome {
    let response = match watched {
        Ok(response) => response,
        Err(error) => {
            return RelayRequestOutcome {
                display_event: None,
                encrypted_response: None,
                error: Some(error),
            }
        }
    };
    match serde_json::to_vec(&response).ok().and_then(|plaintext| {
        relay_crypto::encrypt_payload_for_peer(daemon_private_key, client_public_key, &plaintext)
            .ok()
    }) {
        Some(encrypted_response) => RelayRequestOutcome {
            display_event: None,
            encrypted_response: Some(encrypted_response),
            error: None,
        },
        None => RelayRequestOutcome {
            display_event: None,
            encrypted_response: None,
            error: Some(relay_error(
                "relay_request_failed",
                "failed to encrypt relay response",
                false,
            )),
        },
    }
}

fn validate_cli_relay_sender_key(
    request: &LocalDaemonRequest,
    encrypted_sender_public_key: &str,
) -> Result<(), RelayError> {
    let claimed_thumbprint = match request {
        LocalDaemonRequest::JoinTerminalPairingLink(request) => {
            request.public_key_thumbprint.as_deref()
        }
        LocalDaemonRequest::IssueCloudRelayClientToken(request) => {
            request.public_key_thumbprint.as_deref()
        }
        LocalDaemonRequest::ResolveKernelClientConnection(request) => {
            request.public_key_thumbprint.as_deref()
        }
        LocalDaemonRequest::IssueRelayClientToken(request) => {
            Some(request.public_key_thumbprint.as_str())
        }
        _ => return Ok(()),
    };
    let Some(claimed_thumbprint) = claimed_thumbprint else {
        // Legacy pairing and unbound client-token requests retain non-viewer behavior.
        return Ok(());
    };
    let sender_thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(encrypted_sender_public_key);
    if claimed_thumbprint == sender_thumbprint {
        return Ok(());
    }
    Err(relay_error(
        "unauthorized",
        "CLI relay key thumbprint does not match its encrypted relay sender key",
        false,
    ))
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod cli_relay_sender_tests {
    use super::*;

    #[test]
    fn terminal_pairing_join_requires_proof_of_the_claimed_cli_key() {
        let sender_public_key = "Y2xpLXB1YmxpYy1rZXk=";
        let thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(sender_public_key);
        let request = LocalDaemonRequest::JoinTerminalPairingLink(
            crate::local::JoinTerminalPairingLinkRequest {
                pairing_link: "chariox-terminal-pair-v1.test".to_string(),
                terminal_id: Some("cli-terminal-1".to_string()),
                terminal_type: Some(crate::local::TerminalType::Cli),
                alias: None,
                public_key_thumbprint: Some(thumbprint),
            },
        );

        assert!(validate_cli_relay_sender_key(&request, sender_public_key).is_ok());
        assert!(validate_cli_relay_sender_key(&request, "foreign-public-key").is_err());
    }

    #[test]
    fn key_bound_client_token_request_requires_the_encrypted_cli_key() {
        let sender_public_key = "Y2xpLXB1YmxpYy1rZXk=";
        let thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(sender_public_key);
        let request = LocalDaemonRequest::IssueCloudRelayClientToken(
            crate::local::IssueCloudRelayClientTokenRequest {
                target_daemon_alias: "home".to_string(),
                client_id: "cli-terminal-1".to_string(),
                session_id: None,
                public_key_thumbprint: Some(thumbprint),
            },
        );

        assert!(validate_cli_relay_sender_key(&request, sender_public_key).is_ok());
        assert!(validate_cli_relay_sender_key(&request, "foreign-public-key").is_err());
    }

    #[test]
    fn legacy_terminal_pairing_join_without_thumbprint_remains_non_viewer_compatible() {
        let request = LocalDaemonRequest::JoinTerminalPairingLink(
            crate::local::JoinTerminalPairingLinkRequest {
                pairing_link: "chariox-terminal-pair-v1.test".to_string(),
                terminal_id: Some("cli-terminal-1".to_string()),
                terminal_type: Some(crate::local::TerminalType::Cli),
                alias: None,
                public_key_thumbprint: None,
            },
        );

        assert!(validate_cli_relay_sender_key(&request, "any-key").is_ok());
    }
}

#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing ParsedRelayClientMessage typed actor payload layout"
)]
enum ParsedRelayClientMessage {
    Request(ParsedRelayClientRequest),
    BrowserImportDelivery(crate::runtime::browser_import_payload::BrowserImportDeliveryRequest),
    LocalBrowserConnect(LocalBrowserConnectRequest),
    LocalBrowserRenew(LocalBrowserRenewRequest),
    LocalTerminalConnect(LocalTerminalConnectRequest),
    LocalTerminalRenew(LocalBrowserRenewRequest),
}

/// MP-08/MP-11 protocol 520: terminal admission uses the shared service and
/// paired Origin, with an explicitly short lease rather than a short token.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalTerminalConnectEnvelope {
    local_terminal_connect: LocalTerminalConnectRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalTerminalConnectRequest {
    #[serde(default)]
    offer: Option<String>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalTerminalRenewEnvelope {
    local_terminal_renew: LocalBrowserRenewRequest,
}

/// Protocol 520: encrypted renewal handle and one-use sequence, relay only.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalBrowserRenewRequest {
    grant: String,
    sequence: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalBrowserRenewEnvelope {
    local_browser_renew: LocalBrowserRenewRequest,
}

/// Protocol 520: `{"local_browser_connect":{}}`, encrypted with the browser key
/// bound into the caller's relay identity. Protocol 917: an SDP `offer` asks
/// for the WebRTC data-channel carrier instead of the loopback WebSocket.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalBrowserConnectRequest {
    #[serde(default)]
    offer: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalBrowserConnectEnvelope {
    local_browser_connect: LocalBrowserConnectRequest,
}

#[derive(Debug)]
struct ParsedRelayClientRequest {
    command_id: Option<String>,
    request: LocalDaemonRequest,
    /// Protocol 568: set by a kernel gateway forwarding for an external agent.
    on_behalf_of: Option<crate::local::OnBehalfOf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayClientRequestEnvelope {
    #[serde(default)]
    command_id: Option<String>,
    request: LocalDaemonRequest,
    #[serde(default)]
    on_behalf_of: Option<crate::local::OnBehalfOf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserImportDeliveryEnvelope {
    browser_import_delivery: crate::runtime::browser_import_payload::BrowserImportDeliveryRequest,
}

fn parse_relay_client_request(bytes: &[u8]) -> Result<ParsedRelayClientMessage, serde_json::Error> {
    if let Ok(envelope) = serde_json::from_slice::<LocalTerminalConnectEnvelope>(bytes) {
        return Ok(ParsedRelayClientMessage::LocalTerminalConnect(
            envelope.local_terminal_connect,
        ));
    }
    if let Ok(envelope) = serde_json::from_slice::<LocalTerminalRenewEnvelope>(bytes) {
        return Ok(ParsedRelayClientMessage::LocalTerminalRenew(
            envelope.local_terminal_renew,
        ));
    }
    if let Ok(envelope) = serde_json::from_slice::<BrowserImportDeliveryEnvelope>(bytes) {
        return Ok(ParsedRelayClientMessage::BrowserImportDelivery(
            envelope.browser_import_delivery,
        ));
    }
    if let Ok(envelope) = serde_json::from_slice::<LocalBrowserRenewEnvelope>(bytes) {
        return Ok(ParsedRelayClientMessage::LocalBrowserRenew(
            envelope.local_browser_renew,
        ));
    }
    if let Ok(envelope) = serde_json::from_slice::<LocalBrowserConnectEnvelope>(bytes) {
        return Ok(ParsedRelayClientMessage::LocalBrowserConnect(
            envelope.local_browser_connect,
        ));
    }
    let envelope_error = match serde_json::from_slice::<RelayClientRequestEnvelope>(bytes) {
        Ok(envelope) => {
            return Ok(ParsedRelayClientMessage::Request(
                ParsedRelayClientRequest {
                    command_id: envelope
                        .command_id
                        .filter(|command_id| !command_id.trim().is_empty()),
                    request: envelope.request,
                    on_behalf_of: envelope.on_behalf_of,
                },
            ));
        }
        Err(error) => error,
    };
    // A request with no envelope. When the payload has the envelope's `request` field, its own fault
    // is the answer: reading it as a bare request would name the envelope's `command_id` as an unknown
    // request variant.
    serde_json::from_slice(bytes)
        .map(|request| {
            ParsedRelayClientMessage::Request(ParsedRelayClientRequest {
                command_id: None,
                request,
                on_behalf_of: None,
            })
        })
        .map_err(|bare_error| {
            if has_request_field(bytes) {
                envelope_error
            } else {
                bare_error
            }
        })
}

fn has_request_field(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Probe {
        #[serde(rename = "request")]
        _request: serde::de::IgnoredAny,
    }
    serde_json::from_slice::<Probe>(bytes).is_ok()
}

#[derive(Debug)]
enum RelayDispatchOutcome {
    Response(Value),
    RelayError(RelayError),
}

/// A request a kernel gateway forwarded for an external agent. This kernel
/// decides for itself from `on_behalf_of`: the human-only set is refused here,
/// and a state-changing request is reserved durably before it runs so a retry
/// of an interrupted one is answered "outcome unknown" instead of run again.
#[allow(
    clippy::too_many_arguments,
    reason = "One dispatch seam shared with ordinary requests"
)]
async fn dispatch_on_behalf_of(
    router: &CommandRouter,
    command_sequence: &AtomicU64,
    mut caller: KernelCaller,
    request: LocalDaemonRequest,
    command_id: Option<String>,
    on_behalf_of: &crate::local::OnBehalfOf,
    gateway_public_key: &str,
) -> RelayDispatchOutcome {
    use crate::runtime::kernel_gateway::ledger::{
        self, is_repeatable, reads_calls, Failure, Settled,
    };
    // An older kernel vouches for its Assistant also while the Assistant works on a guest's words,
    // and this kernel cannot see that. So it is taken for an Assistant only where that kernel's own
    // version allowed one; everything else is judged as any agent's.
    let state = router.runtime_state();
    let mut on_behalf_of = std::borrow::Cow::Borrowed(on_behalf_of);
    // Row 2782: an owner's agent on another kernel may export a debug bundle only when that
    // origin kernel enforces the guest-in-turn check; older or unknown kernels stay refused.
    if matches!(request, LocalDaemonRequest::ExportDebugBundle(_))
        && on_behalf_of
            .grant_id
            .starts_with(crate::runtime::state::reach::REACH_PREFIX)
        && !state.kernel_checks_for_guests(&on_behalf_of.origin_kernel)
    {
        if let Some((reason, retryable)) = state
            .assistant_word_refusal(&on_behalf_of.origin_kernel)
            .await
        {
            return RelayDispatchOutcome::RelayError(relay_error(
                crate::runtime::kernel_access::Refusal::HumanOnly.code(),
                reason,
                retryable,
            ));
        }
    }
    if on_behalf_of.is_owner_assistant()
        && !crate::runtime::state::kernel_access::policy::assistant_allowed_without_guest_check(
            &request,
        )
        && !state.kernel_checks_for_guests(&on_behalf_of.origin_kernel)
    {
        let mut as_agent = on_behalf_of.clone().into_owned();
        as_agent.assistant = false;
        // Only a request that is refused to an agent and allowed to an Assistant waits here.
        let only_for_an_assistant =
            (crate::runtime::router::is_assistant_frontend_request(&request)
                || state
                    .authorize_on_behalf_of_request(&as_agent, &request)
                    .is_err())
                && state
                    .authorize_on_behalf_of_request(&on_behalf_of, &request)
                    .is_ok();
        if !only_for_an_assistant {
            on_behalf_of = std::borrow::Cow::Owned(as_agent);
        } else if let Some((reason, retryable)) = state
            .assistant_word_refusal(&on_behalf_of.origin_kernel)
            .await
        {
            return RelayDispatchOutcome::RelayError(relay_error(
                crate::runtime::kernel_access::Refusal::HumanOnly.code(),
                reason,
                retryable,
            ));
        }
    }
    let on_behalf_of = &*on_behalf_of;
    // A decision answered through the paired gateway is the external agent's, not a person's.
    // So is any of the person's own frontend channels (their views, browser, notes, App views),
    // Messages requests or requests the person's switches for agents decide, when an agent forwards
    // them: only the person's own gateway grant sends those as the person, so the target judges an
    // agent's as the agent's (row 1177, row 1336, row 1769). Everything else keeps the paired
    // gateway's terminal class, so its attachments can run shells.
    let from_the_person = on_behalf_of
        .grant_id
        .starts_with(crate::runtime::state::reach::OWNER_GRANT_PREFIX);
    if matches!(
        request,
        LocalDaemonRequest::RespondToInteraction(_)
            | LocalDaemonRequest::AnswerUserDomainInteraction(_)
    ) || (!from_the_person
        && (crate::runtime::router::is_human_frontend_request(&request)
            || crate::runtime::state::is_agent_messages_write(&request)
            || crate::runtime::state::is_decided_by_agent_switches(&request)))
    {
        caller.connection_class = Some(crate::local::KernelConnectionClass::ExternalAgent);
        // The origin vouches for the live window; `is_forwarded_sudo` reads it.
        if on_behalf_of.grant_id.starts_with("sudo:")
            && crate::runtime::state::is_decided_by_agent_switches(&request)
        {
            caller.caller_id.clone_from(&on_behalf_of.grant_id);
        }
    }
    // The Inbox says which agent dismissed or snoozed a sign-in notice, by the name its own
    // kernel gives it (row 1926).
    if !from_the_person && matches!(request, LocalDaemonRequest::SetInboxCardState(_)) {
        caller.connection_class = Some(crate::local::KernelConnectionClass::ExternalAgent);
        caller.caller_id = on_behalf_of.harness.clone();
    }
    if let Err(error) = router
        .runtime_state()
        .authorize_on_behalf_of_request(on_behalf_of, &request)
    {
        let refusal = crate::runtime::kernel_access::Refusal::of(&error);
        return RelayDispatchOutcome::RelayError(relay_error(
            refusal.code(),
            refusal.message(),
            false,
        ));
    }
    if let LocalDaemonRequest::GetGatewayCommandStatus(status) = &request {
        if status.command_id.trim().is_empty() {
            return RelayDispatchOutcome::RelayError(relay_error(
                "command_id_required",
                "Specify the original command ID.",
                false,
            ));
        }
        let key = ledger::key_for_grant(
            gateway_public_key,
            &on_behalf_of.grant_id,
            &status.command_id,
        );
        return match router
            .kernel_gateway()
            .ledger()
            .status(&key, &on_behalf_of.grant_id)
            .await
        {
            Ok(value) => RelayDispatchOutcome::Response(
                serde_json::to_value(LocalDaemonResponse::GatewayCommandStatus {
                    command_id: status.command_id.clone(),
                    status: value,
                })
                .expect("command status serializes"),
            ),
            Err(error) => RelayDispatchOutcome::RelayError(relay_error(
                &error.code,
                &error.message,
                error.retryable,
            )),
        };
    }
    if crate::runtime::state::is_outside_event_request(&request) {
        let id = format!(
            "outside:{}:{}",
            on_behalf_of.origin_kernel, on_behalf_of.grant_id
        );
        let result = match &request {
            LocalDaemonRequest::WaitEvents(wait) => {
                router
                    .runtime_state()
                    .outside_wait(&id, wait, None, None)
                    .await
            }
            _ => router.runtime_state().outside_part_request(
                &id,
                false,
                caller.user_id.as_deref(),
                &request,
            ),
        };
        return match result {
            Ok(response) => RelayDispatchOutcome::Response(
                serde_json::to_value(response).expect("typed event response serializes"),
            ),
            Err(error) => RelayDispatchOutcome::RelayError(map_relay_error(&error)),
        };
    }
    // Row 1176: the person's App views for an assistant of the owner, as its kernel vouched.
    // A change among them (open, close, call) runs in the receipt ledger like any other.
    let for_assistant = on_behalf_of.is_owner_assistant()
        && crate::runtime::state::assistant_app_view_request(&request);
    // The origin telling this kernel its grant ended or still lives is idempotent and
    // only removes or keeps authority this kernel already gave, so it needs neither a
    // command id nor a ledger entry.
    if ends_remote_sudo(on_behalf_of, &request)
        || matches!(request, LocalDaemonRequest::RenewKernelSudoRequester(_))
    {
        let command = KernelCommand::from_local_request_with_caller(
            command_id.unwrap_or_else(|| format!("gw-end-{}", crate::session::unix_epoch_ms())),
            KernelCommandSource::RelayClient,
            caller,
            None,
            None,
            &request,
        );
        return remote_sudo_outcome(router, &command, on_behalf_of, &request).await;
    }
    router
        .runtime_state()
        .audit_gateway_request(on_behalf_of, &request);
    if is_repeatable(&request) && for_assistant {
        let command = KernelCommand::from_local_request_with_caller(
            command_id
                .unwrap_or_else(|| format!("gw-assistant-{}", crate::session::unix_epoch_ms())),
            KernelCommandSource::RelayClient,
            caller,
            None,
            None,
            &request,
        );
        return remote_assistant_outcome(router, &command, &request, on_behalf_of).await;
    }
    let forwarded_assistant_origin = on_behalf_of.is_owner_assistant().then(|| {
        let origin_label = on_behalf_of
            .origin_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(on_behalf_of.origin_kernel.as_str());
        format!("Assistant on {} ({})", origin_label, on_behalf_of.grant_id)
    });
    // Row 1936: what an agent of another machine asks for stays an agent's request on this kernel.
    let forwarded_for_agent = (!from_the_person).then(|| ForwardedAgent::of(on_behalf_of));
    if is_repeatable(&request) || reads_calls(&request) {
        let mut outcome = dispatch_forwarded_request(
            router,
            command_sequence,
            caller,
            request,
            command_id,
            None,
            false,
            forwarded_assistant_origin,
            forwarded_for_agent,
        )
        .await;
        if let RelayDispatchOutcome::Response(ref mut value) = outcome {
            crate::runtime::external_response::redact_on_behalf_of_credential_response(value);
        }
        return outcome;
    }
    let Some(command_id) = command_id else {
        return RelayDispatchOutcome::RelayError(relay_error(
            "command_id_required",
            "a state-changing request through the gateway needs a command id",
            false,
        ));
    };
    let mut command = KernelCommand::from_local_request_with_caller(
        command_id.clone(),
        KernelCommandSource::RelayClient,
        caller.clone(),
        None,
        None,
        &request,
    );
    command.forwarded_assistant_origin = forwarded_assistant_origin.clone();
    command.forwarded_for_agent = forwarded_for_agent.clone();
    let recheck_command = command.clone();
    let recheck_request = request.clone();
    if let Err(error) = router
        .authorize_cached_replay(&recheck_command, &recheck_request)
        .await
    {
        return RelayDispatchOutcome::RelayError(map_relay_error(&error));
    }
    let fingerprint = CommandFingerprint::for_app_control(&command, &request)
        .with_gateway_grant(&on_behalf_of.grant_id);
    let key = ledger::key_for_grant(gateway_public_key, &on_behalf_of.grant_id, &command_id);
    let ran_fresh = std::sync::atomic::AtomicBool::new(false);
    let settled = router
        .kernel_gateway()
        .ledger()
        .run(&key, fingerprint, async {
            ran_fresh.store(true, Ordering::Release);
            let outcome = if matches!(request, LocalDaemonRequest::RequestKernelSudo(_)) {
                remote_sudo_outcome(router, &command, on_behalf_of, &request).await
            } else if for_assistant {
                remote_assistant_outcome(router, &command, &request, on_behalf_of).await
            } else if matches!(&request, LocalDaemonRequest::RunCommand(command) if matches!(command.operation, crate::local::RunCommandOperation::ExecOpen { .. })) {
                match router.dispatch_gateway_exec(command.clone(), request, on_behalf_of, gateway_public_key).await {
                    Ok(response) => RelayDispatchOutcome::Response(serde_json::to_value(response).expect("typed exec response serializes")),
                    Err(error) => RelayDispatchOutcome::RelayError(map_relay_error(&error)),
                }
            } else if !from_the_person && crate::runtime::state::is_sms_send(&request) {
                approved_agent_text_outcome(router, &command, &on_behalf_of.grant_id, request).await
            } else {
                dispatch_forwarded_request(
                    router,
                    command_sequence,
                    caller,
                    request,
                    Some(command_id.clone()),
                    None,
                    false,
                    forwarded_assistant_origin.clone(),
                    forwarded_for_agent,
                )
                .await
            };
            match outcome {
                RelayDispatchOutcome::Response(value) => Ok(value),
                RelayDispatchOutcome::RelayError(error) => Err(Failure {
                    code: error.code,
                    message: error.message,
                    retryable: error.retryable,
                }),
            }
        })
        .await;
    if !ran_fresh.load(Ordering::Acquire) && matches!(settled, Settled::Done(_)) {
        let origin = Some(crate::runtime::kernel_gateway::origins::Named {
            kernel: on_behalf_of.origin_kernel.as_str(),
            name: on_behalf_of.origin_name.as_deref(),
            harness: on_behalf_of.harness.as_str(),
        });
        match router
            .kernel_gateway()
            .admit_origin(gateway_public_key, origin)
        {
            Ok(true) => {}
            Ok(false) => {
                return RelayDispatchOutcome::RelayError(relay_error(
                    "authorization_denied",
                    "this machine's owner revoked that gateway (unpaired or revoked)",
                    false,
                ));
            }
            Err(error) => {
                return RelayDispatchOutcome::RelayError(relay_error(
                    "gateway_origins_unavailable",
                    &error.to_string(),
                    true,
                ));
            }
        }
        if let Err(error) = router
            .runtime_state()
            .authorize_on_behalf_of_request(on_behalf_of, &recheck_request)
        {
            let refusal = crate::runtime::kernel_access::Refusal::of(&error);
            return RelayDispatchOutcome::RelayError(relay_error(
                refusal.code(),
                refusal.message(),
                false,
            ));
        }
        if let Err(error) = router
            .authorize_cached_replay(&recheck_command, &recheck_request)
            .await
        {
            return RelayDispatchOutcome::RelayError(map_relay_error(&error));
        }
    }
    match settled {
        Settled::Done(Ok(mut value)) => {
            crate::runtime::external_response::redact_on_behalf_of_credential_response(&mut value);
            RelayDispatchOutcome::Response(value)
        }
        Settled::Done(Err(failure)) => RelayDispatchOutcome::RelayError(relay_error(
            &failure.code,
            &failure.message,
            failure.retryable,
        )),
        Settled::OutcomeUnknown => RelayDispatchOutcome::RelayError(relay_error(
            "kernel_outcome_unknown",
            "This request may or may not have run on that kernel. Check its state (for example list the sessions there) before asking again; it is not run a second time.",
            false,
        )),
        Settled::Conflict(detail) => RelayDispatchOutcome::RelayError(relay_error(
            "duplicate_command_conflict",
            &detail.format_message(&command_id),
            false,
        )),
        Settled::Unavailable(reason) => {
            RelayDispatchOutcome::RelayError(relay_error("ledger_unavailable", &reason, true))
        }
    }
}

/// A text an agent on another kernel sends (row 1336):
/// recorded as the agent's. This phone's own switch for agents' texts decides (row 1628).
async fn approved_agent_text_outcome(
    router: &CommandRouter,
    command: &KernelCommand,
    grant_id: &str,
    request: LocalDaemonRequest,
) -> RelayDispatchOutcome {
    let LocalDaemonRequest::Messages(request) = request else {
        unreachable!("the caller matched a Messages send");
    };
    let owner = crate::runtime::command::command_caller_user_id(command);
    let forwarded_person_asked = matches!(
        command.forwarded_for_agent,
        Some(crate::runtime::command::ForwardedAgent::InChariox {
            person_asked: true,
            ..
        })
    );
    match router
        .runtime_state()
        .messages_for_approved_agent(&owner, grant_id, request.command, forwarded_person_asked)
        .await
    {
        Ok(result) => RelayDispatchOutcome::Response(
            serde_json::to_value(LocalDaemonResponse::Messages { result })
                .expect("typed Messages response serializes"),
        ),
        // Refused for want of the person's yes: the same answer as every such refusal, no retry.
        Err(error) => RelayDispatchOutcome::RelayError(
            match crate::runtime::kernel_access::Refusal::exact(&error) {
                Some(refusal) => relay_error(refusal.code(), refusal.message(), false),
                None => map_relay_error(&error),
            },
        ),
    }
}

async fn remote_assistant_outcome(
    router: &CommandRouter,
    command: &KernelCommand,
    request: &LocalDaemonRequest,
    on_behalf_of: &crate::local::OnBehalfOf,
) -> RelayDispatchOutcome {
    match router
        .runtime_state()
        .remote_assistant_app_view_request(command, request, on_behalf_of)
        .await
    {
        Ok(response) => RelayDispatchOutcome::Response(
            serde_json::to_value(response).expect("App view response serializes"),
        ),
        Err(error) => RelayDispatchOutcome::RelayError(map_relay_error(&error)),
    }
}

/// The origin's grant id as the grant to revoke: the one revoke a forwarded request may make.
fn ends_remote_sudo(on_behalf_of: &crate::local::OnBehalfOf, request: &LocalDaemonRequest) -> bool {
    matches!(request, LocalDaemonRequest::RevokeKernelAccessGrant(revoke)
        if revoke.grant_id.as_deref() == Some(on_behalf_of.grant_id.as_str()))
}

async fn remote_sudo_outcome(
    router: &CommandRouter,
    command: &KernelCommand,
    on_behalf_of: &crate::local::OnBehalfOf,
    request: &LocalDaemonRequest,
) -> RelayDispatchOutcome {
    match router
        .dispatch_remote_sudo(command, on_behalf_of, request)
        .await
    {
        Ok(response) => {
            let mut response = serde_json::to_value(response).unwrap_or(Value::Null);
            crate::local::redact_client_response_value(&mut response);
            RelayDispatchOutcome::Response(response)
        }
        Err(error) => {
            let error = map_kernel_error(&error);
            RelayDispatchOutcome::RelayError(relay_error(
                &error.code,
                &error.message,
                error.retryable,
            ))
        }
    }
}

async fn dispatch_relay_client_request(
    router: &CommandRouter,
    command_sequence: &AtomicU64,
    caller: KernelCaller,
    request: LocalDaemonRequest,
    command_id: Option<String>,
    command_result_cache: &CommandResultCache,
    same_computer: bool,
) -> RelayDispatchOutcome {
    dispatch_forwarded_request(
        router,
        command_sequence,
        caller,
        request,
        command_id,
        Some(command_result_cache),
        same_computer,
        None,
        None,
    )
    .await
}

/// `forwarded_assistant_origin`: how an approval names the Assistant that sent this.
/// `forwarded_for_agent`: an agent of another machine sent this, and whether its kernel says that the person asked it.
#[allow(
    clippy::too_many_arguments,
    reason = "One dispatch seam shared with ordinary requests"
)]
async fn dispatch_forwarded_request(
    router: &CommandRouter,
    command_sequence: &AtomicU64,
    caller: KernelCaller,
    request: LocalDaemonRequest,
    command_id: Option<String>,
    command_result_cache: Option<&CommandResultCache>,
    same_computer: bool,
    forwarded_assistant_origin: Option<String>,
    forwarded_for_agent: Option<ForwardedAgent>,
) -> RelayDispatchOutcome {
    let sequence = command_sequence.fetch_add(1, Ordering::Relaxed);
    let command_id = command_id.unwrap_or_else(|| {
        format!(
            "relay-client-{}-{sequence}",
            crate::session::unix_epoch_ms()
        )
    });
    let mut command = KernelCommand::from_local_request_with_caller(
        command_id.clone(),
        KernelCommandSource::RelayClient,
        caller,
        None,
        None,
        &request,
    );
    command.same_computer = same_computer;
    command.forwarded_assistant_origin = forwarded_assistant_origin;
    command.forwarded_for_agent = forwarded_for_agent;
    // MD-3: replay must not bypass current terminal admission. Caller identity
    // comes from relay authentication, never the request or command ID.
    if (matches!(
        &request,
        LocalDaemonRequest::KernelBrowser(_)
            | LocalDaemonRequest::Notes(_)
            | LocalDaemonRequest::Dictation(_)
            | LocalDaemonRequest::Messages(_)
            | LocalDaemonRequest::Voice(_)
            | LocalDaemonRequest::VoiceConversation(_)
            | LocalDaemonRequest::RespondToHandoff(_)
    ) || matches!(&request, LocalDaemonRequest::Call(call) if !call.open_to_agents()))
        && !command.is_terminal_caller()
        && !router.assistant_frontend_request(&command, &request)
    {
        return RelayDispatchOutcome::RelayError(relay_error(
            "unauthorized",
            "MD-3: authenticated terminal required",
            false,
        ));
    }
    if let Err(error) = router.authorize_relay_collaborator_request(&command, &request) {
        return cached_relay_dispatch_outcome(Box::new(None), Some(map_kernel_error(&error)));
    }
    let browser_revision = match router
        .runtime_state()
        .kernel_browser_receipt_revision(&command, &request)
    {
        Ok(revision) => revision,
        Err(error) => {
            return cached_relay_dispatch_outcome(Box::new(None), Some(map_kernel_error(&error)))
        }
    };
    let fingerprint = (command_result_cache.is_some()
        && request_is_cacheable(&request)
        && !(router.self_host_terminal_pairing_required()
            && matches!(&request, LocalDaemonRequest::JoinTerminalPairingLink(_))))
    .then(|| {
        CommandFingerprint::from_command_and_request(&command, &request)
            .with_browser_protection_revision(browser_revision)
    });
    if let (Some(command_result_cache), Some(fingerprint)) =
        (command_result_cache, fingerprint.as_ref())
    {
        match command_result_cache
            .reserve(&command.command_id, fingerprint)
            .await
        {
            CommandReservation::Wait(mut wait_rx) => {
                // Only a replay of a result that already exists is refused inside the answer
                // window. Every retry that waited for the original to finish is answered: the
                // client abandons an attempt that stalled and keeps the newest, so answering one
                // waiter would leave the live attempt with `duplicate_command_unavailable` after
                // a slice operation that ran for minutes. Answering opens the window for replays.
                let ready = wait_rx.try_recv().ok();
                let replay_of_finished = ready.is_some();
                let waited = match ready {
                    Some(cached) => Ok(cached),
                    None => wait_rx.await,
                };
                return match waited {
                    Ok(_)
                        if !command_result_cache.may_answer_retry(&command.command_id)
                            && replay_of_finished =>
                    {
                        RelayDispatchOutcome::RelayError(relay_error(
                            "duplicate_command_unavailable",
                            "original duplicate command result was unavailable",
                            true,
                        ))
                    }
                    Ok(cached) => {
                        if let Err(error) = router
                            .runtime_state()
                            .validate_kernel_browser_receipt(&command, &request, browser_revision)
                            .await
                        {
                            return cached_relay_dispatch_outcome(
                                Box::new(None),
                                Some(map_kernel_error(&error)),
                            );
                        }
                        cached_relay_dispatch_outcome(cached.response_value(), cached.error)
                    }
                    Err(_) => RelayDispatchOutcome::RelayError(relay_error(
                        "duplicate_command_unavailable",
                        "original duplicate command result was unavailable",
                        true,
                    )),
                };
            }
            CommandReservation::Conflict(detail) => {
                return RelayDispatchOutcome::RelayError(relay_error(
                    "duplicate_command_conflict",
                    &detail.format_message(&command.command_id),
                    false,
                ));
            }
            CommandReservation::Dispatch => {}
        }
    }
    #[cfg(test)]
    if let Some(command_result_cache) = command_result_cache {
        command_result_cache.await_dispatch_for_test().await;
    }
    let command_id = command.command_id.clone();
    // Only a mutation (a command with a receipt) can be cancelled before it starts; a read is never held back.
    let gate = fingerprint
        .is_some()
        .then(crate::runtime::start_gate::current)
        .flatten();
    if gate.as_ref().is_some_and(|gate| gate.is_cancelled()) {
        if let Some(command_result_cache) = command_result_cache {
            command_result_cache.release_unstarted(&command_id).await;
        }
        return cancelled_dispatch_outcome();
    }
    let result = crate::runtime::start_gate::scope(gate, router.dispatch(command, request)).await;
    if matches!(&result, Err(error) if crate::runtime::start_gate::is_cancelled_error(error)) {
        if let Some(command_result_cache) = command_result_cache {
            command_result_cache.release_unstarted(&command_id).await;
        }
        return cancelled_dispatch_outcome();
    }
    let outgoing = match result {
        Ok(response) => {
            let mut response = serde_json::to_value(response).unwrap_or(Value::Null);
            crate::local::redact_client_response_value(&mut response);
            KernelOutgoingFrame::Response {
                kernel: None,
                request_id: command_id.clone(),
                response: Box::new(Some(response)),
                error: None,
            }
        }
        Err(error) => KernelOutgoingFrame::Response {
            kernel: None,
            request_id: command_id.clone(),
            response: Box::new(None),
            error: Some(map_kernel_error(&error)),
        },
    };
    if let (Some(command_result_cache), Some(fingerprint)) = (command_result_cache, fingerprint) {
        command_result_cache
            .complete(command_id, fingerprint, &outgoing)
            .await;
    }
    let KernelOutgoingFrame::Response {
        response, error, ..
    } = outgoing
    else {
        unreachable!("relay command dispatch only builds response frames")
    };
    cached_relay_dispatch_outcome(response, error)
}

fn cancelled_dispatch_outcome() -> RelayDispatchOutcome {
    RelayDispatchOutcome::RelayError(relay_error(
        "request_cancelled",
        "the request was cancelled before it started: the client lost authority",
        true,
    ))
}

#[allow(
    clippy::boxed_local,
    reason = "Consumes the already boxed response frame without moving a large payload through the caller stack"
)]
fn cached_relay_dispatch_outcome(
    response: Box<Option<Value>>,
    error: Option<KernelTransportError>,
) -> RelayDispatchOutcome {
    if let Some(error) = error {
        return RelayDispatchOutcome::RelayError(relay_error(
            &error.code,
            &error.message,
            error.retryable,
        ));
    }
    RelayDispatchOutcome::Response((*response).unwrap_or(Value::Null))
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[path = "daemon_requests_browser_import_tests.rs"]
mod browser_import_tests;

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use crate::agent::{AgentInstance, GridPosition, RemoteAgentBinding};
    use crate::local::LocalDaemonResponse;
    use base64::Engine;

    #[test]
    fn the_largest_machine_file_chunk_fits_one_relayed_request() {
        let request = crate::local::LocalDaemonRequest::WriteKernelFile(
            crate::local::WriteKernelFileRequest {
                upload_id: uuid::Uuid::nil(),
                path: "p".repeat(4096),
                offset: u64::MAX,
                data_base64: base64::engine::general_purpose::STANDARD.encode(vec![
                    0u8;
                    crate::local::KERNEL_FILE_MAX_CHUNK_BYTES
                        as usize
                ]),
                total_size: u64::MAX,
                sha256: Some("a".repeat(64)),
                overwrite: true,
            },
        );
        let plaintext =
            serde_json::json!({ "command_id": "c".repeat(128), "request": request }).to_string();
        assert!(plaintext.len() + 16 <= super::request_limits::SMALL_REQUEST_BYTES);
    }

    #[test]
    fn the_largest_app_file_answer_fits_one_relayed_request() {
        use crate::durable_state::app_file_grants::{MAX_FILES, MAX_TOTAL_BYTES};
        let share = MAX_TOTAL_BYTES / MAX_FILES;
        let files = (0..MAX_FILES)
            .map(|index| crate::local::AppFileContents {
                name: format!("{index}{}", "n".repeat(254)),
                contents_base64: base64::engine::general_purpose::STANDARD.encode(vec![0u8; share]),
            })
            .collect();
        let request =
            crate::local::LocalDaemonRequest::GrantAppFile(crate::local::GrantAppFileRequest {
                session_id: "s".repeat(128),
                operation_id: "o".repeat(128),
                files,
            });
        let plaintext =
            serde_json::json!({ "command_id": "c".repeat(128), "request": request }).to_string();
        // AES-GCM adds a 16-byte tag to the plaintext.
        assert!(plaintext.len() + 16 <= super::request_limits::SMALL_REQUEST_BYTES);
    }

    #[test]
    fn runtime_identity_observation_uses_the_normal_encrypted_daemon_request_envelope() {
        let payload = serde_json::json!({
            "command_id": "observe-1",
            "request": {
                "ObserveKernelRuntimeIdentity": {
                    "environmentId": "environment-1",
                    "expectedGeneration": 4
                }
            }
        });
        let parsed = super::parse_relay_client_request(payload.to_string().as_bytes())
            .expect("normal relay request");
        let super::ParsedRelayClientMessage::Request(request) = parsed else {
            panic!("observation must use the normal daemon request path")
        };
        assert_eq!(request.command_id.as_deref(), Some("observe-1"));
        assert!(matches!(
            request.request,
            crate::local::LocalDaemonRequest::ObserveKernelRuntimeIdentity(
                crate::local::ObserveKernelRuntimeIdentityRequest {
                    environment_id,
                    expected_generation: 4,
                }
            ) if environment_id == "environment-1"
        ));
    }

    #[test]
    fn encrypted_delivery_parser_keeps_cookie_payload_out_of_daemon_requests_and_debug() {
        let generated_value = format!("generated-{}", crate::session::unix_epoch_ms());
        let payload = serde_json::json!([{
            "name":"session", "value":generated_value, "domain":"example.test", "path":"/"
        }])
        .to_string();
        let envelope = serde_json::json!({
            "browser_import_delivery": {
                "request_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "selection": {
                    "session_id":"room-1", "attachment_id":"attachment-1",
                    "environment_id":"environment-1", "runtime_generation":1,
                    "tab_id":"tab-1", "document_revision":1, "source_store_id":"normal",
                    "domains":["example.test"], "partition_sites":[], "overwrite":false
                },
                "payload_base64":base64::engine::general_purpose::STANDARD.encode(payload.as_bytes())
            }
        });
        let parsed = super::parse_relay_client_request(envelope.to_string().as_bytes()).unwrap();
        let super::ParsedRelayClientMessage::BrowserImportDelivery(delivery) = parsed else {
            panic!("delivery must not parse as a local daemon request")
        };
        assert!(!format!("{delivery:?}").contains(&generated_value));
        let (_, _, decoded) = delivery.into_parts();
        assert!(decoded.as_str().contains(&generated_value));

        let mut public_request = envelope["browser_import_delivery"].clone();
        public_request["selection"]["cookies"] = serde_json::json!([{}]);
        assert!(super::parse_relay_client_request(
            serde_json::json!({"request":public_request})
                .to_string()
                .as_bytes()
        )
        .is_err());
    }

    #[test]
    fn an_invalid_request_inside_an_envelope_is_refused_for_its_own_fault() {
        for (payload, fault) in [
            (
                r#"{"command_id":"c-1","request":{"FutureRequest":{}}}"#,
                "FutureRequest",
            ),
            (
                r#"{"command_id":"c-1","request":{"GetSlice":{"slice_ref":17}}}"#,
                "invalid type: integer `17`",
            ),
        ] {
            let error = match super::parse_relay_client_request(payload.as_bytes()) {
                Ok(_) => panic!("{payload} must not parse"),
                Err(error) => error,
            };
            let message = error.to_string();
            assert!(message.contains(fault), "{message}");
            assert!(!message.contains("command_id"), "{message}");
        }
        // A bare request keeps its own error.
        let error = match super::parse_relay_client_request(br#"{"FutureRequest":{}}"#) {
            Ok(_) => panic!("a bare unknown request must not parse"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("FutureRequest"));
    }

    #[test]
    fn relay_client_response_projection_redacts_remote_relay_token() {
        let mut agent = AgentInstance::new(
            "agent-1",
            "agent-ref-1",
            "session-1",
            Some("reviewer".to_string()),
            "codex",
            Some("gpt-5.6-sol".to_string()),
            Some("high".to_string()),
            None,
            GridPosition {
                row: 0,
                col: 0,
                row_span: 1,
                col_span: 1,
            },
        );
        agent.set_remote_execution(Some(RemoteAgentBinding {
            worker_kernel_id: "worker-1".to_string(),
            worker_machine_id: "machine-1".to_string(),
            execution_lease_id: "lease-1".to_string(),
            leased_agent_id: "agent-1".to_string(),
            active_worker_provider_run_id: None,
            relay_url: Some("wss://relay.example".to_string()),
            relay_token: Some("secret-token".to_string()),
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        }));

        let mut response = serde_json::to_value(LocalDaemonResponse::AgentMovedToRemote { agent })
            .expect("response should serialize");
        crate::local::redact_client_response_value(&mut response);

        assert!(response
            .pointer("/AgentMovedToRemote/agent/remote_execution/relay_token")
            .is_none());
        assert_eq!(
            response
                .pointer("/AgentMovedToRemote/agent/remote_execution/relay_url")
                .and_then(serde_json::Value::as_str),
            Some("wss://relay.example")
        );
        assert_eq!(
            response
                .pointer("/AgentMovedToRemote/agent/remote_execution/relay_peer_protocol_version")
                .and_then(serde_json::Value::as_u64),
            Some(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION as u64)
        );
    }

    #[test]
    fn relay_client_response_projection_preserves_issued_client_tokens() {
        let cloud_token = LocalDaemonResponse::CloudRelayClientTokenIssued {
            profile: crate::local::CloudRelayProfile {
                api_url: "https://cloud.example".to_string(),
                email: "user@example.com".to_string(),
                account_id: "account-1".to_string(),
                user_id: "user-1".to_string(),
                account_slug: "account".to_string(),
                realm_id: "realm-1".to_string(),
                relay_url: "wss://relay.example".to_string(),
                issuer_id: "issuer-1".to_string(),
                client_id: None,
                client_alias: None,
                machine_id: None,
                kernel_id: None,
                kernel_enrolled: false,
                token_expires_at_ms: None,
            },
            token: crate::local::CloudRelayRuntimeToken {
                relay_url: "wss://relay.example".to_string(),
                relay_token: "issued-runtime-token".to_string(),
                token_expires_at: "2099-01-01T00:00:00Z".to_string(),
            },
        };
        let connection = LocalDaemonResponse::KernelClientConnectionResolved {
            connection: crate::local::KernelClientConnection {
                relay_url: "wss://relay.example".to_string(),
                relay_token: "issued-client-token".to_string(),
                target_daemon_id: None,
                target_daemon_alias: None,
                token_expires_at: None,
                machine_id: None,
                kernel_id: None,
            },
        };

        for mut response in [
            serde_json::to_value(cloud_token).expect("cloud token should serialize"),
            serde_json::to_value(connection).expect("client connection should serialize"),
        ] {
            crate::local::redact_client_response_value(&mut response);
            assert!(
                response.to_string().contains("issued-runtime-token")
                    || response.to_string().contains("issued-client-token")
            );
        }
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod reply_ceiling_tests {
    use super::*;

    fn seal(plaintext: Vec<u8>) -> RelayRequestOutcome {
        seal_for("machine_file.read", plaintext)
    }

    fn seal_for(request_kind: &'static str, plaintext: Vec<u8>) -> RelayRequestOutcome {
        let daemon = crate::config::DaemonConfig::for_tests();
        let client = crate::config::DaemonConfig::for_tests();
        seal_reply(
            plaintext,
            None,
            SealContext {
                request_kind,
                command_id: Some("read-1"),
                received_at_ms: crate::session::unix_epoch_ms(),
                daemon_private_key: &daemon.relay_private_key,
                client_public_key: &client.relay_public_key,
                framed: false,
            },
        )
    }

    #[test]
    fn a_full_person_asset_chunk_reply_seals_under_the_relay_ceiling() {
        use base64::Engine;
        let data = vec![0u8; crate::local::PERSON_ASSET_CHUNK_BYTES as usize];
        let reply = serde_json::to_vec(&serde_json::json!({
            "response": {
                "PersonAssetChunk": {
                    "sha256": "ab".repeat(32),
                    "offset": u64::MAX,
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(data),
                    "size": u64::MAX,
                    "eof": false
                }
            }
        }))
        .unwrap();
        let sealed = seal_for("person_doc.asset_read", reply);
        assert!(
            sealed.error.is_none(),
            "full PersonAssetChunk reply was refused: {:?}",
            sealed.error
        );
        assert!(sealed.encrypted_response.is_some());
        let envelope = chariox_relay::protocol::RelayEnvelope::DaemonResponse {
            relay_request_id: "person-asset-chunk".into(),
            encrypted_response: sealed.encrypted_response,
            error: None,
        };
        assert!(crate::transport::relay_client::relay_envelope_uses_event_lane(&envelope));
    }

    // The per-client bound on bulk replies only covers a reply the relay client queues as bulk:
    // the largest file chunk must be one, or a download would run on the priority lane.
    #[test]
    fn a_full_file_chunk_reply_is_queued_as_bulk() {
        use base64::Engine;
        let data = vec![0u8; crate::local::KERNEL_FILE_MAX_CHUNK_BYTES as usize];
        let reply = serde_json::to_vec(&serde_json::json!({
            "response": {
                "KernelFileChunk": {
                    "path": "p".repeat(512),
                    "offset": u64::MAX,
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(data),
                    "size": u64::MAX,
                    "eof": false
                }
            }
        }))
        .unwrap();
        let sealed = seal(reply);
        let on_the_wire = sealed.encrypted_response.as_ref().unwrap().ciphertext.len();
        assert!(
            on_the_wire <= 128 * 1024,
            "a reply of {on_the_wire} bytes holds the link for too long"
        );
        let envelope = chariox_relay::protocol::RelayEnvelope::DaemonResponse {
            relay_request_id: "chunk".into(),
            encrypted_response: sealed.encrypted_response,
            error: None,
        };
        assert!(crate::transport::relay_client::relay_envelope_uses_event_lane(&envelope));
    }

    // MP-08 / MP-09 / MP-10 / MP-11 (relayflood): nothing bounded how big one reply could be.
    #[test]
    fn a_reply_over_the_ceiling_is_a_typed_error() {
        let logs = crate::logging::capture::start();
        let outcome = seal(vec![b'x'; 2 * 1024 * 1024]);
        assert!(outcome.encrypted_response.is_none());
        let error = outcome.error.expect("a 2 MiB reply is refused");
        assert_eq!(error.code, "reply_too_large");
        assert_eq!(error.message, REPLY_TOO_LARGE);
        assert!(!error.retryable);
        assert!(
            logs.records().iter().any(|record| record
                .contains("relay reply over the ceiling was not sent")
                && record.contains("\"request_kind\":\"machine_file.read\"")),
            "the log names the request kind"
        );
        // A file chunk (64 KiB of data, about 117 KB on the wire) stays well below the ceiling.
        let chunk = seal(vec![b'x'; 90 * 1024]);
        assert!(chunk.error.is_none() && chunk.encrypted_response.is_some());
    }

    #[tokio::test]
    async fn row3296_gateway_external_agents_do_not_share_or_collide_on_same_command_id() {
        let dir = crate::test_support::TestTempDir::new("row3296-gw-isolation");
        let worktree = dir.path().join("wt");
        std::fs::create_dir(&worktree).unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config_path = dir.path().join("private/config.toml");
        config.publication_control_state_root = Some(dir.path().join("control"));
        let state_root = config.private_runtime_state_root();
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ));
        let sequence = AtomicU64::new(1);
        let create = LocalDaemonRequest::CreateSession(crate::session::CreateSessionRequest::new(
            worktree.to_string_lossy().as_ref(),
            worktree.to_string_lossy().as_ref(),
        ));
        let mut caller = KernelCaller::for_relay_request(None);
        caller.user_id = Some("local".into());
        let obo = |origin_kernel: &str, grant_id: &str| crate::local::OnBehalfOf {
            origin_kernel: origin_kernel.into(),
            origin_name: Some(origin_kernel.into()),
            grant_id: grant_id.into(),
            harness: "claude".into(),
            assistant: false,
            person_asked: false,
        };
        let session_id = |outcome: RelayDispatchOutcome| match outcome {
            RelayDispatchOutcome::Response(value) => value["SessionCreated"]["session_id"]
                .as_str()
                .or_else(|| value["SessionCreated"]["session"]["id"].as_str())
                .unwrap_or_else(|| panic!("SessionCreated response: {value}"))
                .to_owned(),
            RelayDispatchOutcome::RelayError(error) => {
                panic!("expected SessionCreated, got error {error:?}")
            }
        };

        // Agent A on Gateway 1 creates a Room under command_id = "shared-cmd-id".
        let first_id = session_id(
            dispatch_on_behalf_of(
                &router,
                &sequence,
                caller.clone(),
                create.clone(),
                Some("shared-cmd-id".into()),
                &obo("gw-1", "grant-a"),
                "gw-1-pubkey",
            )
            .await,
        );

        // Agent A repeating the same command_id on Gateway 1 gets the exact first Room back.
        let replay_id = session_id(
            dispatch_on_behalf_of(
                &router,
                &sequence,
                caller.clone(),
                create.clone(),
                Some("shared-cmd-id".into()),
                &obo("gw-1", "grant-a"),
                "gw-1-pubkey",
            )
            .await,
        );
        assert_eq!(
            first_id, replay_id,
            "same agent retry must replay first answer"
        );

        // Agent B on the SAME gateway with a DIFFERENT grant must get its own Room, never Agent A's
        // answer and never a conflict naming Agent A's command.
        let same_gw_other_grant = session_id(
            dispatch_on_behalf_of(
                &router,
                &sequence,
                caller.clone(),
                create.clone(),
                Some("shared-cmd-id".into()),
                &obo("gw-1", "grant-b"),
                "gw-1-pubkey",
            )
            .await,
        );
        assert_ne!(
            first_id, same_gw_other_grant,
            "another grant on the same gateway must never receive Agent A's Room"
        );

        // Agent C on a DIFFERENT gateway with the same command_id must also get its own Room,
        // never Agent A's cached answer.
        let other_gw_agent = session_id(
            dispatch_on_behalf_of(
                &router,
                &sequence,
                caller.clone(),
                create.clone(),
                Some("shared-cmd-id".into()),
                &obo("gw-2", "grant-c"),
                "gw-2-pubkey",
            )
            .await,
        );
        assert_ne!(
            first_id, other_gw_agent,
            "an agent on another gateway must never receive Agent A's Room"
        );
        assert_ne!(same_gw_other_grant, other_gw_agent);

        // DetachFromSession twice through the gateway with the same command_id must replay
        // the first SessionDetached receipt even though the attachment no longer exists.
        let attach_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "AttachToSession": {
                "session_id": first_id.clone(),
                "client_id": "gw-client",
                "capability_level": "FullTerminal"
            }
        }))
        .unwrap();
        let attachment_id = match dispatch_on_behalf_of(
            &router,
            &sequence,
            caller.clone(),
            attach_req,
            Some("gw-attach-detach-test".into()),
            &obo("gw-1", "grant-a"),
            "gw-1-pubkey",
        )
        .await
        {
            RelayDispatchOutcome::Response(value) => value["SessionAttached"]["attachment"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("expected SessionAttached: {value}"))
                .to_owned(),
            other => panic!("expected SessionAttached, got {other:?}"),
        };
        let detach_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "DetachFromSession": {
                "attachment_id": attachment_id
            }
        }))
        .unwrap();
        let detach_1 = dispatch_on_behalf_of(
            &router,
            &sequence,
            caller.clone(),
            detach_req.clone(),
            Some("gw-detach-twice".into()),
            &obo("gw-1", "grant-a"),
            "gw-1-pubkey",
        )
        .await;
        let detach_2 = dispatch_on_behalf_of(
            &router,
            &sequence,
            caller.clone(),
            detach_req,
            Some("gw-detach-twice".into()),
            &obo("gw-1", "grant-a"),
            "gw-1-pubkey",
        )
        .await;
        match (detach_1, detach_2) {
            (RelayDispatchOutcome::Response(v1), RelayDispatchOutcome::Response(v2)) => {
                assert_eq!(
                    v1, v2,
                    "gateway DetachFromSession repeat must replay first answer"
                );
            }
            (r1, r2) => panic!("expected matching SessionDetached responses, got ({r1:?}, {r2:?})"),
        }

        // Reusing Agent A's command_id with different content is refused with a plain sentence.
        let different = LocalDaemonRequest::DeleteSession(crate::local::DeleteSessionRequest {
            session_ref: first_id.clone(),
            workspace_id: None,
        });
        match dispatch_on_behalf_of(
            &router,
            &sequence,
            caller.clone(),
            different,
            Some("shared-cmd-id".into()),
            &obo("gw-1", "grant-a"),
            "gw-1-pubkey",
        )
        .await
        {
            RelayDispatchOutcome::RelayError(error) => {
                assert_eq!(error.code, "duplicate_command_conflict");
                assert!(!error.retryable);
                assert!(
                    error.message.contains("shared-cmd-id")
                        && error
                            .message
                            .contains("retry with a fresh unique command_id"),
                    "conflict message should be a clear plain sentence: {}",
                    error.message
                );
            }
            other => panic!("expected duplicate_command_conflict, got {other:?}"),
        }

        // Narrowing: if Agent A's caller loses membership on an existing Room, replaying a
        // Room-scoped mutation with the same command_id must be refused, not replayed.
        let spawn: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "SpawnAgent": {
                "session_id": first_id.clone(),
                "provider": "dev-stub",
                "alias": "gw-agent",
                "model": null,
                "effort": null,
                "worktree_id": null
            }
        }))
        .unwrap();
        let guest_caller = KernelCaller {
            user_id: Some("guest-member".into()),
            ..caller.clone()
        };
        let mut session = router
            .runtime_state()
            .get_session_for_test(&first_id)
            .expect("created session");
        session.add_member(
            "guest-member",
            Some("local".into()),
            crate::session::CollaborationLevel::Full,
        );
        router.replace_session_for_test(session.clone());
        let spawned = dispatch_on_behalf_of(
            &router,
            &sequence,
            guest_caller.clone(),
            spawn.clone(),
            Some("gw-narrow-spawn".into()),
            &obo("gw-1", "grant-guest"),
            "gw-1-pubkey",
        )
        .await;
        assert!(
            matches!(spawned, RelayDispatchOutcome::Response(_)),
            "{spawned:?}"
        );

        // Narrow the Room: replace the session without `guest-member`.
        let narrowed = crate::session::RuntimeSession::new(
            &first_id,
            crate::session::ProjectId::new(session.project_id()).unwrap(),
            None,
            worktree.to_string_lossy().as_ref(),
            worktree.to_string_lossy().as_ref(),
            "machine",
            "kernel",
        );
        router.replace_session_for_test(narrowed);
        match dispatch_on_behalf_of(
            &router,
            &sequence,
            guest_caller,
            spawn,
            Some("gw-narrow-spawn".into()),
            &obo("gw-1", "grant-guest"),
            "gw-1-pubkey",
        )
        .await
        {
            RelayDispatchOutcome::RelayError(error) => {
                assert_eq!(error.code, "relay_request_failed", "{error:?}");
                assert!(
                    error.message.contains("is not a member of session"),
                    "expected session membership refusal: {error:?}"
                );
            }
            other => panic!("narrowed member must not receive cached gateway answer: {other:?}"),
        }

        // Gateway revoked: replaying Agent A's command_id after the target revokes the gateway
        // must be refused instead of returning the cached Room.
        let origin_path = crate::runtime::kernel_gateway::origins::path_in(&state_root);
        let origin = crate::runtime::kernel_gateway::origins::Named {
            kernel: "gw-1",
            name: Some("gw-1"),
            harness: "claude",
        };
        assert!(router
            .kernel_gateway()
            .admit_origin("gw-1-pubkey", Some(origin))
            .unwrap());
        let listed = crate::runtime::kernel_gateway::origins::entries(&origin_path).unwrap();
        let client_id = listed[0].client_id();
        crate::runtime::kernel_gateway::origins::revoke(&origin_path, &client_id)
            .unwrap()
            .unwrap();
        match dispatch_on_behalf_of(
            &router,
            &sequence,
            caller,
            create,
            Some("shared-cmd-id".into()),
            &obo("gw-1", "grant-a"),
            "gw-1-pubkey",
        )
        .await
        {
            RelayDispatchOutcome::RelayError(error) => {
                assert_eq!(error.code, "authorization_denied", "{error:?}");
            }
            other => panic!("revoked gateway must not receive cached answer: {other:?}"),
        }
    }
}
