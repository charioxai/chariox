//! Protocol 1025: `ui_surface` subscriptions over the relay and the four requests of a UI surface. The
//! subscription task holds the surface's stream; `RegisterUiSurface` names that subscription by its relay id,
//! which only its client holds, and the surface's client is the requester's authenticated identity.
use super::request_errors::{map_relay_error, relay_error};
use super::subscriptions::{relay_subscription_task_key, RelaySubscriptionTask};
use super::*;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::command::KernelCaller;
use crate::runtime::ui_surface::{
    person_client, UiSurfaceError, UI_SURFACE_SENTINEL_ID, UI_SURFACE_SUBSCRIPTION_SCOPE,
};
use crate::transport::ui_surface_feed::run_ui_surface_feed;

pub(super) struct UiSurfaceSubscription {
    pub(super) relay_request_id: String,
    pub(super) relay_subscription_id: String,
    pub(super) client_public_key: String,
    pub(super) heartbeat_interval: Duration,
}

pub(super) async fn handle_subscribe(
    router: &Arc<CommandRouter>,
    outgoing_tx: &RelayOutgoingSender,
    subscription_tasks: &super::subscriptions::RelaySubscriptionTasks,
    event_runtime: &Arc<RelayEventRuntime>,
    subscription: UiSurfaceSubscription,
) -> Result<(), DaemonError> {
    let UiSurfaceSubscription {
        relay_request_id,
        relay_subscription_id,
        client_public_key,
        heartbeat_interval,
    } = subscription;
    let ack = match encrypt_json_response(
        router,
        &client_public_key,
        serde_json::json!({ "ok": true, "resumed_from_event_id": null }),
    )
    .await
    {
        Ok(ack) => ack,
        Err(error) => {
            return send_outgoing_envelope(
                outgoing_tx,
                RelayEnvelope::DaemonResponse {
                    relay_request_id,
                    encrypted_response: None,
                    error: Some(map_relay_error(&error)),
                },
            );
        }
    };
    send_outgoing_envelope(
        outgoing_tx,
        RelayEnvelope::DaemonResponse {
            relay_request_id,
            encrypted_response: Some(ack),
            error: None,
        },
    )?;
    let task_key = relay_subscription_task_key(
        UI_SURFACE_SENTINEL_ID,
        UI_SURFACE_SENTINEL_ID,
        Some(UI_SURFACE_SUBSCRIPTION_SCOPE),
        &relay_subscription_id,
    );
    // Opened before the task runs, so a register right after the ack finds it.
    let stream = router
        .runtime_state()
        .ui_surfaces()
        .open_stream(&relay_subscription_id);
    let end_notice = super::subscriptions::SubscriptionEndNotice {
        router: Arc::clone(router),
        outgoing_tx: outgoing_tx.clone(),
        subscription_id: relay_subscription_id.clone(),
        client_public_key: client_public_key.clone(),
        event_runtime: Arc::clone(event_runtime),
        event_stream_id: UI_SURFACE_SUBSCRIPTION_SCOPE.to_string(),
        session_id: UI_SURFACE_SENTINEL_ID.to_string(),
    };
    let task = tokio::spawn(end_notice.announce_end_of({
        let router = Arc::clone(router);
        let outgoing_tx = outgoing_tx.clone();
        let event_runtime = Arc::clone(event_runtime);
        let subscription_id = relay_subscription_id.clone();
        let client_public_key = client_public_key.clone();
        async move {
            run_ui_surface_feed(stream, heartbeat_interval, |event| {
                let router = Arc::clone(&router);
                let outgoing_tx = outgoing_tx.clone();
                let event_runtime = Arc::clone(&event_runtime);
                let subscription_id = subscription_id.clone();
                let client_public_key = client_public_key.clone();
                async move {
                    if matches!(event, KernelEvent::Heartbeat { .. })
                        && !event_runtime.claim_heartbeat(
                            &client_public_key,
                            super::events::HeartbeatLane::Inventory,
                            heartbeat_interval,
                        )
                    {
                        return true;
                    }
                    super::events::emit_relay_event(
                        &router,
                        &outgoing_tx,
                        &subscription_id,
                        &client_public_key,
                        &event_runtime,
                        UI_SURFACE_SUBSCRIPTION_SCOPE,
                        event,
                    )
                    .await
                    .is_ok()
                }
            })
            .await;
        }
    }));
    if let Some(existing) = subscription_tasks.lock().await.insert(
        task_key,
        RelaySubscriptionTask {
            relay_subscription_id,
            client_public_key,
            display_id: None,
            display_pump: None,
            _terminal_lease: None,
            resource_watch: None,
            handle: task,
        },
    ) {
        existing.handle.abort();
    }
    Ok(())
}

fn relay_refusal(error: UiSurfaceError) -> RelayError {
    relay_error(&error.code, &error.message, false)
}

/// Answers the four requests of a UI surface; `None` for any other request.
pub(super) fn answer(
    router: &CommandRouter,
    caller: &KernelCaller,
    request: &LocalDaemonRequest,
) -> Option<Result<LocalDaemonResponse, RelayError>> {
    let surfaces = router.runtime_state().ui_surfaces().clone();
    let answered = match request {
        LocalDaemonRequest::RegisterUiSurface(register) => {
            let Some(client) = person_client(caller) else {
                return Some(Err(relay_error(
                    "invalid_ui_surface",
                    "only a person's client registers a UI surface",
                    false,
                )));
            };
            surfaces
                .register(&client, register.clone())
                .map(|surface_id| LocalDaemonResponse::UiSurfaceRegistered { surface_id })
        }
        LocalDaemonRequest::UpdateUiState(update) => surfaces
            .update_state(update.clone())
            .map(|revision| LocalDaemonResponse::UiStateUpdated { revision }),
        LocalDaemonRequest::AnswerUiAction(answer) => {
            let call_id = answer.call_id.clone();
            surfaces
                .answer(answer.clone())
                .map(|()| LocalDaemonResponse::UiActionAnswered { call_id })
        }
        LocalDaemonRequest::UnregisterUiSurface(unregister) => surfaces
            .unregister(&unregister.surface_id)
            .map(|()| LocalDaemonResponse::UiSurfaceUnregistered {
                surface_id: unregister.surface_id.clone(),
            }),
        _ => return None,
    };
    Some(answered.map_err(relay_refusal))
}
