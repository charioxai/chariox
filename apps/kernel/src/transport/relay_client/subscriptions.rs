// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Relay subscription task lifecycle and event polling loops.

use std::future::Future;

use futures_util::FutureExt;

use super::request_errors::{map_relay_error, relay_error};
use super::*;
use crate::runtime::projection::SessionSnapshotProjection;
use crate::runtime_transport::{interval_due, RoomListDue, RoomListSequences};
use crate::transport::agent_turn_feed::AgentTurnFeed;
use crate::transport::component_update_feed::ComponentUpdateFeed;
use crate::transport::home_audit_feed::HomeAuditFeed;
use crate::transport::kernel_protocol::{requested_heartbeat_interval, RoomListEventProjection};
use crate::transport::passkey_prompt_feed::PasskeyPromptFeed;
use chariox_relay::protocol::RelayCallerIdentity;

pub(super) type RelaySubscriptionTasks = Arc<Mutex<BTreeMap<String, RelaySubscriptionTask>>>;

/// Who a relay subscription serves: the caller's user and, for its passkey
/// popups (protocol 403), its connection class.
pub(super) struct RelaySubscriber {
    pub(super) caller: crate::runtime::command::KernelCaller,
    pub(super) same_computer: bool,
    pub(super) user_id: String,
    pub(super) connection_class: crate::local::KernelConnectionClass,
    /// Protocol 596: the interval of this subscription's `heartbeat` events.
    pub(super) heartbeat_interval: Duration,
}

/// Resolves as soon as this device's screen lock engages for `caller` (never for remote clients).
pub(super) async fn wait_until_device_screen_locked(
    router: &CommandRouter,
    caller: &crate::runtime::command::KernelCaller,
    same_computer: bool,
) {
    let mut rx = router
        .runtime_state()
        .device_services()
        .subscribe_lock_changes();
    loop {
        if router.is_device_screen_locked(caller, same_computer) {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

pub(super) struct RelaySubscriptionTask {
    pub(super) relay_subscription_id: String,
    pub(super) client_public_key: String,
    pub(super) display_id: Option<String>,
    /// MP-08/MP-10: protocol 491 push pump of a display subscription.
    pub(super) display_pump: Option<Arc<super::display_pump::DisplayPump>>,
    /// Keeps the viewer's browser actor registered; the relay ends the viewer by ending its
    /// subscriptions (a goodbye or a lost connection alike), so releasing the last one releases it.
    pub(super) _terminal_lease: Option<crate::runtime::kernel_browser_host::TerminalLease>,
    /// Protocol 1006: the watch inbox of a `kernel_resources` subscription.
    pub(super) resource_watch:
        Option<crate::transport::kernel_resource_feed::KernelResourceWatchSender>,
    pub(super) handle: JoinHandle<()>,
}

/// Tells a viewer when the kernel's task for one of its subscriptions ends while its connection stays up. The
/// viewer watches its lane's shared `heartbeat`, which a surviving sibling keeps arriving, so only this event
/// shows it that this subscription stopped. An unsubscribe aborts the task before it gets here.
pub(super) struct SubscriptionEndNotice {
    pub(super) router: Arc<CommandRouter>,
    pub(super) outgoing_tx: RelayOutgoingSender,
    pub(super) subscription_id: String,
    pub(super) client_public_key: String,
    pub(super) event_runtime: Arc<RelayEventRuntime>,
    pub(super) event_stream_id: String,
    pub(super) session_id: String,
}

impl SubscriptionEndNotice {
    pub(super) async fn announce_end_of(self, task: impl Future<Output = ()>) {
        // A panic ends the task too; the viewer must hear of it the same way.
        let _ = std::panic::AssertUnwindSafe(task).catch_unwind().await;
        let _ = emit_relay_event(
            &self.router,
            &self.outgoing_tx,
            &self.subscription_id,
            &self.client_public_key,
            &self.event_runtime,
            &self.event_stream_id,
            KernelEvent::SubscriptionEnded {
                session_id: self.session_id,
            },
        )
        .await;
    }
}

/// The lease of the browser actor `caller` acts as, if it is an authenticated terminal.
pub(super) fn terminal_lease(
    router: &CommandRouter,
    caller: &crate::runtime::command::KernelCaller,
) -> Option<crate::runtime::kernel_browser_host::TerminalLease> {
    let state = router.runtime_state();
    let context = state.kernel_browser_terminal_actor(caller).ok()?;
    Some(state.kernel_browser_terminal_lease(&context))
}

pub(super) async fn abort_subscription_tasks(
    _router: &Arc<CommandRouter>,
    subscription_tasks: &RelaySubscriptionTasks,
) {
    let mut guard = subscription_tasks.lock().await;
    for task in guard.values() {
        task.handle.abort();
        if let Some(pump) = &task.display_pump {
            pump.stop_on(subscription_tasks);
        }
    }
    guard.clear();
}

pub(super) async fn remove_relay_subscription_task_by_relay_id(
    subscription_tasks: &RelaySubscriptionTasks,
    relay_subscription_id: &str,
) -> Option<RelaySubscriptionTask> {
    let mut guard = subscription_tasks.lock().await;
    let task_key = guard.iter().find_map(|(key, task)| {
        (task.relay_subscription_id == relay_subscription_id).then(|| key.clone())
    })?;
    guard.remove(&task_key)
}

pub(super) fn relay_subscription_task_key(
    session_id: &str,
    attachment_id: &str,
    subscription_scope: Option<&str>,
    relay_subscription_id: &str,
) -> String {
    let scope = subscription_scope.unwrap_or("session");
    format!("{scope}\u{1f}{session_id}\u{1f}{attachment_id}\u{1f}{relay_subscription_id}")
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing handle_relay_subscribe operation signature and explicit context arguments"
)]
pub(super) async fn handle_relay_subscribe(
    router: &Arc<CommandRouter>,
    outgoing_tx: &RelayOutgoingSender,
    subscription_tasks: &RelaySubscriptionTasks,
    event_runtime: &Arc<RelayEventRuntime>,
    relay_request_id: String,
    relay_subscription_id: String,
    session_id: String,
    attachment_id: String,
    caller_identity: Option<RelayCallerIdentity>,
    client_public_key: String,
    subscription_scope: Option<String>,
    resume_from_event_id: Option<u64>,
    heartbeat_interval_ms: Option<u64>,
) -> Result<(), DaemonError> {
    handle_relay_subscribe_with_locality(
        router,
        outgoing_tx,
        subscription_tasks,
        event_runtime,
        relay_request_id,
        relay_subscription_id,
        session_id,
        attachment_id,
        caller_identity,
        client_public_key,
        subscription_scope,
        resume_from_event_id,
        heartbeat_interval_ms,
        false,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing handle_relay_subscribe operation signature and explicit context arguments"
)]
pub(super) async fn handle_relay_subscribe_with_locality(
    router: &Arc<CommandRouter>,
    outgoing_tx: &RelayOutgoingSender,
    subscription_tasks: &RelaySubscriptionTasks,
    event_runtime: &Arc<RelayEventRuntime>,
    relay_request_id: String,
    relay_subscription_id: String,
    session_id: String,
    attachment_id: String,
    caller_identity: Option<RelayCallerIdentity>,
    client_public_key: String,
    subscription_scope: Option<String>,
    resume_from_event_id: Option<u64>,
    heartbeat_interval_ms: Option<u64>,
    same_computer: bool,
) -> Result<(), DaemonError> {
    if let Err(error) = super::trigger_visitor::refuse_listening(caller_identity.as_ref()) {
        send_outgoing_envelope(
            outgoing_tx,
            RelayEnvelope::DaemonResponse {
                relay_request_id,
                encrypted_response: None,
                error: Some(error),
            },
        )?;
        return Ok(());
    }
    let grant = match router.admit_relay_stream(
        &client_public_key,
        caller_identity
            .as_ref()
            .filter(|identity| identity.public_key_thumbprint.is_some())
            .map(|identity| identity.subject.as_str()),
    ) {
        Ok(grant) => grant,
        Err(error) => {
            send_outgoing_envelope(
                outgoing_tx,
                RelayEnvelope::DaemonResponse {
                    relay_request_id,
                    encrypted_response: None,
                    error: Some(map_relay_error(&error)),
                },
            )?;
            return Ok(());
        }
    };
    let paired = grant.is_some();
    if subscription_scope.as_deref()
        != Some(crate::transport::kernel_resource_feed::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE)
        && router.is_device_screen_locked(
            &subscriber_caller(router, grant.clone(), caller_identity.clone()),
            same_computer,
        )
    {
        send_outgoing_envelope(
            outgoing_tx,
            RelayEnvelope::DaemonResponse {
                relay_request_id,
                encrypted_response: None,
                error: Some(relay_error(
                    "device_locked",
                    router.runtime_state().device_services().locked_message(),
                    false,
                )),
            },
        )?;
        return Ok(());
    }
    if chariox_relay::frame_transport::is_display_scope(subscription_scope.as_deref()) {
        return super::browser_display::handle_subscribe(
            router,
            outgoing_tx,
            subscription_tasks,
            super::browser_display::DisplaySubscription {
                request_id: relay_request_id,
                relay_id: relay_subscription_id,
                display_id: session_id,
                generation: attachment_id,
                identity: caller_identity,
                public_key: client_public_key,
                resume: resume_from_event_id,
                recover: subscription_scope.as_deref()
                    == Some(chariox_relay::frame_transport::DISPLAY_RESUME_SCOPE),
                same_computer,
            },
        )
        .await;
    }
    let heartbeat_interval = match requested_heartbeat_interval(
        heartbeat_interval_ms,
        relay_subscription_heartbeat_interval(),
    ) {
        Ok(interval) => interval,
        Err(error) => {
            send_outgoing_envelope(
                outgoing_tx,
                RelayEnvelope::DaemonResponse {
                    relay_request_id,
                    encrypted_response: None,
                    error: Some(relay_error(&error.code, &error.message, error.retryable)),
                },
            )?;
            return Ok(());
        }
    };
    if subscription_scope.as_deref()
        == Some(crate::transport::kernel_resource_feed::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE)
    {
        return super::kernel_resources::handle_subscribe(
            router,
            outgoing_tx,
            subscription_tasks,
            event_runtime,
            super::kernel_resources::KernelResourcesSubscription {
                relay_request_id,
                relay_subscription_id,
                client_public_key,
                heartbeat_interval,
            },
        )
        .await;
    }
    if subscription_scope.as_deref()
        == Some(crate::runtime::ui_surface::UI_SURFACE_SUBSCRIPTION_SCOPE)
    {
        return super::ui_surface::handle_subscribe(
            router,
            outgoing_tx,
            subscription_tasks,
            event_runtime,
            super::ui_surface::UiSurfaceSubscription {
                relay_request_id,
                relay_subscription_id,
                client_public_key,
                heartbeat_interval,
                subscriber: subscriber_caller(router, grant, caller_identity.clone()),
                same_computer,
            },
        )
        .await;
    }
    let terminal_scope = match subscription_scope.as_deref() {
        Some(super::room_terminal_stream::ROOM_TERMINAL_SCOPE) => Some(
            crate::room_terminal::TerminalScope::room(session_id.clone()),
        ),
        Some(super::room_terminal_stream::KERNEL_TERMINAL_SCOPE) => {
            Some(crate::room_terminal::TerminalScope::Kernel)
        }
        _ => None,
    };
    if let Some(scope) = terminal_scope {
        return super::room_terminal_stream::handle_subscribe(
            router,
            outgoing_tx,
            subscription_tasks,
            super::room_terminal_stream::RoomTerminalSubscription {
                request_id: relay_request_id,
                relay_id: relay_subscription_id,
                scope,
                address: attachment_id,
                identity: caller_identity,
                public_key: client_public_key,
                from_offset: resume_from_event_id,
                heartbeat_interval,
                same_computer,
            },
        )
        .await;
    }
    let subscriber = RelaySubscriber {
        heartbeat_interval,
        caller: subscriber_caller(router, grant, caller_identity.clone()),
        same_computer,
        user_id: if paired {
            router.self_host_terminal_owner_user_id()
        } else {
            relay_subscription_caller_user_id(caller_identity.as_ref())
        },
        connection_class: if paired {
            crate::local::KernelConnectionClass::Terminal
        } else {
            crate::runtime::command::relay_connection_class(caller_identity.as_ref())
        },
    };
    let is_inventory_subscription =
        subscription_scope.as_deref() == Some(ROOM_LIST_SUBSCRIPTION_SCOPE);
    if resume_from_event_id.is_none() {
        crate::logging::info_with_fields(
            "daemon.relay_client",
            "relay subscription request received",
            serde_json::json!({
                "relay_request_id": relay_request_id,
                "relay_subscription_id": relay_subscription_id,
                "session_id": session_id,
                "attachment_id": attachment_id,
                "subscription_scope": subscription_scope,
                "resume_from_event_id": resume_from_event_id,
                "is_room_list_subscription": is_inventory_subscription,
            }),
        );
    } else {
        crate::logging::debug_with_fields(
            "daemon.relay_client",
            "relay subscription resume request received",
            serde_json::json!({
                "relay_request_id": relay_request_id,
                "relay_subscription_id": relay_subscription_id,
                "session_id": session_id,
                "attachment_id": attachment_id,
                "subscription_scope": subscription_scope,
                "resume_from_event_id": resume_from_event_id,
                "is_room_list_subscription": is_inventory_subscription,
            }),
        );
    }
    if !is_inventory_subscription
        && (session_id == ROOM_LIST_SENTINEL_ID || attachment_id == ROOM_LIST_SENTINEL_ID)
    {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "room-list inventory sentinel arrived without subscription scope",
            serde_json::json!({
                "relay_request_id": relay_request_id,
                "relay_subscription_id": relay_subscription_id,
                "session_id": session_id,
                "attachment_id": attachment_id,
                "subscription_scope": subscription_scope,
                "diagnosis": "relay or client likely dropped subscription_scope=room_list",
            }),
        );
    }
    if !is_inventory_subscription {
        let validation = if paired {
            router
                .ensure_relay_subscription_attachment_for_user(
                    &session_id,
                    &attachment_id,
                    &subscriber.user_id,
                )
                .await
        } else if let Some(user_id) = caller_identity
            .as_ref()
            .and_then(|identity| identity.user_id.as_deref())
        {
            router
                .ensure_relay_subscription_attachment_for_user(&session_id, &attachment_id, user_id)
                .await
        } else {
            router
                .ensure_relay_subscription_attachment(&session_id, &attachment_id)
                .await
        };
        if let Err(error) = validation {
            let mapped = map_relay_error(&error);
            let resubscribe_required = matches!(
                mapped.code.as_str(),
                "attachment_not_found" | "attachment_not_in_session"
            );
            if resume_from_event_id.is_none() {
                crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "relay subscription attachment validation failed",
                    serde_json::json!({
                        "relay_request_id": relay_request_id,
                        "relay_subscription_id": relay_subscription_id,
                        "session_id": session_id,
                        "attachment_id": attachment_id,
                        "subscription_scope": subscription_scope,
                        "error_code": mapped.code,
                        "retryable": mapped.retryable,
                        "resubscribe_required": resubscribe_required,
                        "error": error.to_string(),
                    }),
                );
            } else {
                crate::logging::debug_with_fields(
                    "daemon.relay_client",
                    "relay subscription resume attachment validation failed",
                    serde_json::json!({
                        "relay_request_id": relay_request_id,
                        "relay_subscription_id": relay_subscription_id,
                        "session_id": session_id,
                        "attachment_id": attachment_id,
                        "subscription_scope": subscription_scope,
                        "error_code": mapped.code,
                        "retryable": mapped.retryable,
                        "resubscribe_required": resubscribe_required,
                        "error": error.to_string(),
                    }),
                );
            }
            send_outgoing_envelope(
                outgoing_tx,
                RelayEnvelope::DaemonResponse {
                    relay_request_id,
                    encrypted_response: None,
                    error: Some(mapped),
                },
            )?;
            return Ok(());
        }
        record_relay_subscription_attachment_heartbeat(
            router,
            &session_id,
            &attachment_id,
            "subscribe",
        )
        .await;
    }
    let task_key = relay_subscription_task_key(
        &session_id,
        &attachment_id,
        subscription_scope.as_deref(),
        &relay_subscription_id,
    );
    let ack = match encrypt_json_response(
        router,
        &client_public_key,
        serde_json::json!({
            "ok": true,
            "resumed_from_event_id": resume_from_event_id,
        }),
    )
    .await
    {
        Ok(ack) => ack,
        Err(error) => {
            send_outgoing_envelope(
                outgoing_tx,
                RelayEnvelope::DaemonResponse {
                    relay_request_id,
                    encrypted_response: None,
                    error: Some(map_relay_error(&error)),
                },
            )?;
            return Ok(());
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
    if subscription_tasks
        .lock()
        .await
        .get(&task_key)
        .is_some_and(|existing| {
            relay_subscription_task_matches(existing, &relay_subscription_id, &client_public_key)
        })
    {
        return Ok(());
    }
    // Taken before the task it replaces is dropped, so a re-subscribing viewer keeps its actor.
    let terminal_lease =
        super::browser_display::stream_caller(router, caller_identity.clone(), &client_public_key)
            .ok()
            .and_then(|caller| terminal_lease(router, &caller));
    if let Some(existing) = subscription_tasks.lock().await.remove(&task_key) {
        existing.handle.abort();
    }
    if !is_inventory_subscription {
        if let Err(error) = replay_recent_relay_events(
            event_runtime,
            router,
            outgoing_tx,
            &relay_subscription_id,
            &client_public_key,
            &session_id,
            &attachment_id,
            resume_from_event_id,
            !matches!(subscription_scope.as_deref(), Some("session_metadata")),
        )
        .await
        {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "failed to replay relay subscription events",
                serde_json::json!({
                    "relay_subscription_id": relay_subscription_id,
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
    let event_stream_id = if is_inventory_subscription {
        ROOM_LIST_SUBSCRIPTION_SCOPE.to_string()
    } else {
        subscription_event_stream_id(&session_id, &attachment_id)
    };
    let end_notice = SubscriptionEndNotice {
        router: Arc::clone(router),
        outgoing_tx: outgoing_tx.clone(),
        subscription_id: relay_subscription_id.clone(),
        client_public_key: client_public_key.clone(),
        event_runtime: Arc::clone(event_runtime),
        event_stream_id,
        session_id: session_id.clone(),
    };
    let task = tokio::spawn(end_notice.announce_end_of(run_relay_subscription_loop(
        Arc::clone(router),
        outgoing_tx.clone(),
        relay_subscription_id.clone(),
        client_public_key.clone(),
        session_id.clone(),
        attachment_id.clone(),
        subscription_scope.clone(),
        Arc::clone(event_runtime),
        resume_from_event_id.is_some(),
        subscriber,
    )));
    subscription_tasks.lock().await.insert(
        task_key,
        RelaySubscriptionTask {
            display_id: None,
            display_pump: None,
            _terminal_lease: terminal_lease,
            relay_subscription_id,
            client_public_key,
            resource_watch: None,
            handle: task,
        },
    );
    Ok(())
}

/// The caller a subscription is admitted as: the paired terminal, else the relay identity.
fn subscriber_caller(
    router: &CommandRouter,
    grant: Option<crate::config::PersistedClientPairing>,
    caller_identity: Option<RelayCallerIdentity>,
) -> crate::runtime::command::KernelCaller {
    grant.map_or_else(
        || crate::runtime::command::KernelCaller::for_relay_request(caller_identity),
        |grant| {
            crate::runtime::command::KernelCaller::from_paired_terminal(
                grant,
                router.self_host_terminal_owner_user_id(),
            )
        },
    )
}

fn relay_subscription_caller_user_id(caller_identity: Option<&RelayCallerIdentity>) -> String {
    caller_identity
        .and_then(|identity| identity.user_id.as_deref())
        .unwrap_or(crate::session::DEFAULT_LOCAL_USER_ID)
        .to_string()
}

fn relay_subscription_task_matches(
    existing: &RelaySubscriptionTask,
    relay_subscription_id: &str,
    client_public_key: &str,
) -> bool {
    existing.relay_subscription_id == relay_subscription_id
        && existing.client_public_key == client_public_key
        && !existing.handle.is_finished()
}

pub(super) async fn handle_relay_unsubscribe(
    router: &Arc<CommandRouter>,
    outgoing_tx: &RelayOutgoingSender,
    subscription_tasks: &RelaySubscriptionTasks,
    relay_request_id: String,
    relay_subscription_id: String,
    client_public_key: String,
) -> Result<(), DaemonError> {
    let existing =
        remove_relay_subscription_task_by_relay_id(subscription_tasks, &relay_subscription_id)
            .await;
    if let Some(task) = existing {
        router
            .runtime_state()
            .ui_surfaces()
            .end_subscription(&relay_subscription_id);
        task.handle.abort();
        if let Some(pump) = &task.display_pump {
            pump.stop_on(subscription_tasks);
        }
    }
    let ack = match encrypt_json_response(
        router,
        &client_public_key,
        serde_json::json!({ "ok": true }),
    )
    .await
    {
        Ok(ack) => ack,
        Err(error) => {
            send_outgoing_envelope(
                outgoing_tx,
                RelayEnvelope::DaemonResponse {
                    relay_request_id,
                    encrypted_response: None,
                    error: Some(map_relay_error(&error)),
                },
            )?;
            return Ok(());
        }
    };
    send_outgoing_envelope(
        outgoing_tx,
        RelayEnvelope::DaemonResponse {
            relay_request_id,
            encrypted_response: Some(ack),
            error: None,
        },
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing run_relay_subscription_loop operation signature and explicit context arguments"
)]
pub(super) async fn run_relay_subscription_loop(
    router: Arc<CommandRouter>,
    outgoing_tx: RelayOutgoingSender,
    subscription_id: String,
    client_public_key: String,
    session_id: String,
    attachment_id: String,
    subscription_scope: Option<String>,
    event_runtime: Arc<RelayEventRuntime>,
    resumed: bool,
    subscriber: RelaySubscriber,
) {
    if subscription_scope.as_deref() == Some("room_list") {
        run_relay_room_list_subscription_loop(
            router,
            outgoing_tx,
            subscription_id,
            client_public_key,
            event_runtime,
            resumed,
            subscriber,
        )
        .await;
        return;
    }
    let mut passkey_prompts =
        PasskeyPromptFeed::new(subscriber.connection_class, &subscriber.user_id);
    let mut component_updates = ComponentUpdateFeed::new(
        &router,
        subscriber.connection_class == crate::local::KernelConnectionClass::Terminal
            && router.relay_caller_acts_for_owner(&subscriber.caller),
    );
    let mut previous_catalog_revision = None;
    let mut previous_snapshot: Option<SessionSnapshotProjection> = None;
    // Reconnect rebuilds this disposable journal cursor.
    let mut skill_cursor = crate::skill::watch::SkillWatchCursor::default();
    let mut last_workflow_design_sequence = 0_u64;
    let mut last_snapshot_projection_sequence: Option<u64> = None;
    let mut next_snapshot_reconciliation_at = Instant::now();
    let mut next_attachment_heartbeat_at = Instant::now();
    let mut next_heartbeat_at = Instant::now();
    let mut agent_turns = AgentTurnFeed::default();
    let mut home_audit = HomeAuditFeed::new(&router);
    let event_stream_id = subscription_event_stream_id(&session_id, &attachment_id);

    loop {
        if router
            .admit_relay_stream(&client_public_key, subscriber.caller.client_id.as_deref())
            .is_err()
            || router.is_device_screen_locked(&subscriber.caller, subscriber.same_computer)
        {
            break;
        }
        for event in [
            passkey_prompts.next_event(&router),
            component_updates.next_event(),
        ]
        .into_iter()
        .flatten()
        {
            if emit_relay_event(
                &router,
                &outgoing_tx,
                &subscription_id,
                &client_public_key,
                &event_runtime,
                &event_stream_id,
                event,
            )
            .await
            .is_err()
            {
                return;
            }
        }
        let client_catalog_sequence = router.client_catalog_change_sequence();
        if previous_catalog_revision != Some(client_catalog_sequence) {
            previous_catalog_revision = Some(client_catalog_sequence);
            if emit_relay_event(
                &router,
                &outgoing_tx,
                &subscription_id,
                &client_public_key,
                &event_runtime,
                &event_stream_id,
                KernelEvent::ClientCatalogChanged {
                    revision: client_catalog_sequence,
                },
            )
            .await
            .is_err()
            {
                break;
            }
        }
        let terminal_attachment_change_sequence =
            router.terminal_attachment_change_sequence(&session_id, &attachment_id);
        let terminal_session_change_sequence = router.terminal_session_change_sequence(&session_id);
        let session_projection_change_sequence =
            router.session_projection_session_change_sequence(&session_id);
        let workflow_design_change_sequence = router.workflow_design_change_sequence();
        let skill_change_sequence = router.room_list_change_sequence();
        let now = Instant::now();
        let should_check_snapshot = previous_snapshot.is_none()
            || last_snapshot_projection_sequence != Some(session_projection_change_sequence)
            || now >= next_snapshot_reconciliation_at;
        let previous_snapshot_for_watch = if should_check_snapshot {
            previous_snapshot.clone()
        } else {
            None
        };
        let watch_result = await_relay_subscription_watch_with_heartbeats(
            router.relay_watch_subscription_state(
                &session_id,
                &attachment_id,
                should_check_snapshot,
                previous_snapshot_for_watch,
                last_workflow_design_sequence,
            ),
            &mut next_attachment_heartbeat_at,
            relay_subscription_heartbeat_interval(),
            || {
                let router = Arc::clone(&router);
                let session_id = session_id.clone();
                let attachment_id = attachment_id.clone();
                async move {
                    record_relay_subscription_attachment_heartbeat(
                        &router,
                        &session_id,
                        &attachment_id,
                        "heartbeat_deadline",
                    )
                    .await;
                }
            },
        )
        .await;
        if should_check_snapshot {
            last_snapshot_projection_sequence = Some(session_projection_change_sequence);
            next_snapshot_reconciliation_at =
                Instant::now() + relay_subscription_snapshot_reconciliation_interval();
        }

        match watch_result {
            WatchResult::Ok {
                records,
                notices,
                completions,
                workflow_design_events,
                workflow_run_updates,
                snapshot,
            } => {
                // The same wake can contain an accepted prompt and a large output
                // backlog. Publish its authoritative projection before that backlog.
                let projection_events = (*snapshot)
                    .map(|snapshot| {
                        let events = crate::runtime_transport::session_projection_events_for_scope(
                            &snapshot,
                            previous_snapshot.as_ref(),
                            !workflow_run_updates.is_empty(),
                            subscription_scope.as_deref(),
                        );
                        agent_turns.observe_snapshot(&snapshot);
                        previous_snapshot = Some(snapshot);
                        events
                    })
                    .unwrap_or_default();
                for event in projection_events {
                    if emit_relay_event(
                        &router,
                        &outgoing_tx,
                        &subscription_id,
                        &client_public_key,
                        &event_runtime,
                        &event_stream_id,
                        event,
                    )
                    .await
                    .is_err()
                    {
                        return;
                    }
                }
                for agent_id in records
                    .iter()
                    .filter_map(|record| record.agent_id.as_deref())
                {
                    agent_turns.mark_changed(agent_id);
                }
                // The ordinary watch has admitted the live attachment. Project
                // and user membership are rechecked inside the scoped read.
                match router
                    .runtime_state()
                    .skill_subscription_events(&session_id, &attachment_id, skill_cursor.clone())
                    .await
                {
                    Ok((next, changes)) => {
                        for change in changes {
                            if emit_relay_event(
                                &router,
                                &outgoing_tx,
                                &subscription_id,
                                &client_public_key,
                                &event_runtime,
                                &event_stream_id,
                                KernelEvent::SkillsChanged {
                                    session_id: session_id.clone(),
                                    change,
                                },
                            )
                            .await
                            .is_err()
                            {
                                return;
                            }
                        }
                        skill_cursor = next;
                    }
                    Err(error) => crate::logging::warn_with_fields(
                        "skills.v2.watch",
                        "Skills event projection requires retry",
                        serde_json::json!({"session_id": session_id, "error": error.to_string()}),
                    ),
                }
                if !matches!(subscription_scope.as_deref(), Some("session_metadata"))
                    && !records.is_empty()
                {
                    let mut terminal_output_failed = false;
                    for records in terminal_output_event_batches(records) {
                        if emit_relay_event(
                            &router,
                            &outgoing_tx,
                            &subscription_id,
                            &client_public_key,
                            &event_runtime,
                            &event_stream_id,
                            KernelEvent::TerminalOutput { records },
                        )
                        .await
                        .is_err()
                        {
                            terminal_output_failed = true;
                            break;
                        }
                    }
                    if terminal_output_failed {
                        break;
                    }
                }
                if !notices.is_empty()
                    && emit_relay_event(
                        &router,
                        &outgoing_tx,
                        &subscription_id,
                        &client_public_key,
                        &event_runtime,
                        &event_stream_id,
                        KernelEvent::RuntimeNotices { notices },
                    )
                    .await
                    .is_err()
                {
                    break;
                }
                for completion in completions {
                    if let Some(agent_id) = completion.agent_id.as_deref() {
                        agent_turns.mark_changed(agent_id);
                    }
                    if emit_relay_event(
                        &router,
                        &outgoing_tx,
                        &subscription_id,
                        &client_public_key,
                        &event_runtime,
                        &event_stream_id,
                        KernelEvent::AssistantMessageCompleted {
                            session_id: completion.session_id,
                            provider_run_id: completion.provider_run_id,
                            agent_id: completion.agent_id,
                            recipient_attachment_ids: completion.recipient_attachment_ids,
                            message_id: completion.message_id,
                            completed_at_ms: completion.completed_at_ms,
                        },
                    )
                    .await
                    .is_err()
                    {
                        return;
                    }
                }
                for workflow_event in workflow_design_events {
                    last_workflow_design_sequence =
                        last_workflow_design_sequence.max(workflow_event.kernel_sequence);
                    if emit_relay_event(
                        &router,
                        &outgoing_tx,
                        &subscription_id,
                        &client_public_key,
                        &event_runtime,
                        &event_stream_id,
                        KernelEvent::WorkflowDesignOp {
                            design_op: workflow_event,
                        },
                    )
                    .await
                    .is_err()
                    {
                        return;
                    }
                }
                for workflow_run in workflow_run_updates {
                    if emit_relay_event(
                        &router,
                        &outgoing_tx,
                        &subscription_id,
                        &client_public_key,
                        &event_runtime,
                        &event_stream_id,
                        KernelEvent::WorkflowRunUpdated {
                            session_id: session_id.clone(),
                            workflow_run: Box::new(workflow_run),
                        },
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                }
                let Some(feed_events) =
                    crate::runtime_transport::await_subscription_work_with_heartbeats(
                        async {
                            let mut events = agent_turns.flush(&router, &session_id).await;
                            events.extend(
                                home_audit
                                    .next_events(
                                        &router,
                                        &session_id,
                                        &attachment_id,
                                        agent_turns.session_agents(),
                                    )
                                    .await,
                            );
                            events
                        },
                        &mut next_heartbeat_at,
                        subscriber.heartbeat_interval,
                        || async {
                            !event_runtime.claim_heartbeat(
                                &client_public_key,
                                HeartbeatLane::Session,
                                subscriber.heartbeat_interval,
                            ) || emit_relay_event(
                                &router,
                                &outgoing_tx,
                                &subscription_id,
                                &client_public_key,
                                &event_runtime,
                                &event_stream_id,
                                KernelEvent::Heartbeat {
                                    session_id: session_id.clone(),
                                },
                            )
                            .await
                            .is_ok()
                        },
                    )
                    .await
                else {
                    break;
                };
                let mut turn_event_failed = false;
                for event in feed_events {
                    if emit_relay_event(
                        &router,
                        &outgoing_tx,
                        &subscription_id,
                        &client_public_key,
                        &event_runtime,
                        &event_stream_id,
                        event,
                    )
                    .await
                    .is_err()
                    {
                        turn_event_failed = true;
                        break;
                    }
                }
                if turn_event_failed {
                    break;
                }

                if Instant::now() >= next_heartbeat_at {
                    if event_runtime.claim_heartbeat(
                        &client_public_key,
                        HeartbeatLane::Session,
                        subscriber.heartbeat_interval,
                    ) && emit_relay_event(
                        &router,
                        &outgoing_tx,
                        &subscription_id,
                        &client_public_key,
                        &event_runtime,
                        &event_stream_id,
                        KernelEvent::Heartbeat {
                            session_id: session_id.clone(),
                        },
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                    next_heartbeat_at = advance_relay_subscription_deadline(
                        next_heartbeat_at,
                        subscriber.heartbeat_interval,
                    );
                }
            }
            WatchResult::Unavailable(message) => {
                let _ = emit_relay_event(
                    &router,
                    &outgoing_tx,
                    &subscription_id,
                    &client_public_key,
                    &event_runtime,
                    &event_stream_id,
                    KernelEvent::SessionUnavailable {
                        session_id: session_id.clone(),
                        message,
                    },
                )
                .await;
                break;
            }
        }

        let _ = timeout(
            next_relay_subscription_wait_duration(
                next_heartbeat_at,
                agent_turns
                    .next_due()
                    .map_or(next_snapshot_reconciliation_at, |due| {
                        due.min(next_snapshot_reconciliation_at)
                    }),
            ),
            async {
                tokio::select! {
                    _ = router.wait_for_terminal_attachment_change_after(
                        &session_id,
                        &attachment_id,
                        terminal_attachment_change_sequence
                    ) => {}
                    _ = router.wait_for_terminal_session_change_after(
                        &session_id,
                        terminal_session_change_sequence
                    ) => {}
                    _ = router.wait_for_session_projection_session_change_after(
                        &session_id,
                        session_projection_change_sequence
                    ) => {}
                    _ = router.wait_for_workflow_design_change_after(
                        workflow_design_change_sequence
                    ) => {}
                    _ = router.wait_for_client_catalog_change_after(client_catalog_sequence) => {}
                    _ = router.wait_for_room_list_change_after(skill_change_sequence) => {}
                    _ = passkey_prompts.changed(&router) => {}
                    _ = component_updates.changed() => {}
                    _ = home_audit.changed() => {}
                    _ = wait_until_device_screen_locked(&router, &subscriber.caller, subscriber.same_computer) => {}
                }
            },
        )
        .await;
    }
}

async fn await_relay_subscription_watch_with_heartbeats<F, T, H, HF>(
    watch: F,
    next_heartbeat_at: &mut Instant,
    heartbeat_interval: Duration,
    mut heartbeat: H,
) -> T
where
    F: Future<Output = T>,
    H: FnMut() -> HF,
    HF: Future<Output = ()>,
{
    tokio::pin!(watch);
    loop {
        if Instant::now() >= *next_heartbeat_at {
            heartbeat().await;
            *next_heartbeat_at =
                advance_relay_subscription_deadline(*next_heartbeat_at, heartbeat_interval);
            continue;
        }
        let wait = next_heartbeat_at
            .checked_duration_since(Instant::now())
            .unwrap_or(Duration::ZERO);
        tokio::select! {
            result = &mut watch => return result,
            _ = sleep(wait) => {
                heartbeat().await;
                *next_heartbeat_at = advance_relay_subscription_deadline(
                    *next_heartbeat_at,
                    heartbeat_interval,
                );
            }
        }
    }
}

async fn record_relay_subscription_attachment_heartbeat(
    router: &Arc<CommandRouter>,
    session_id: &str,
    attachment_id: &str,
    phase: &str,
) {
    if let Err(error) = router
        .renew_terminal_attachment_lease(session_id, attachment_id, crate::session::unix_epoch_ms())
        .await
    {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "failed recording relay subscription attachment heartbeat",
            serde_json::json!({
                "session_id": session_id,
                "attachment_id": attachment_id,
                "phase": phase,
                "error": error.to_string(),
            }),
        );
    }
}

fn relay_subscription_heartbeat_interval() -> Duration {
    Duration::from_millis(WATCH_INTERVAL_MS * RELAY_HEARTBEAT_INTERVAL_TICKS)
}

fn relay_subscription_snapshot_reconciliation_interval() -> Duration {
    Duration::from_millis(WATCH_INTERVAL_MS * SESSION_SNAPSHOT_RECONCILIATION_INTERVAL_TICKS)
}

fn next_relay_subscription_wait_duration(
    next_heartbeat_at: Instant,
    next_snapshot_reconciliation_at: Instant,
) -> Duration {
    next_heartbeat_at
        .min(next_snapshot_reconciliation_at)
        .checked_duration_since(Instant::now())
        .unwrap_or(Duration::ZERO)
}

fn advance_relay_subscription_deadline(mut deadline: Instant, interval: Duration) -> Instant {
    let now = Instant::now();
    while deadline <= now {
        deadline += interval;
    }
    deadline
}

async fn run_relay_room_list_subscription_loop(
    router: Arc<CommandRouter>,
    outgoing_tx: RelayOutgoingSender,
    subscription_id: String,
    client_public_key: String,
    event_runtime: Arc<RelayEventRuntime>,
    resumed: bool,
    subscriber: RelaySubscriber,
) {
    let mut passkey_prompts =
        PasskeyPromptFeed::new(subscriber.connection_class, &subscriber.user_id);
    let mut component_updates = ComponentUpdateFeed::new(
        &router,
        subscriber.connection_class == crate::local::KernelConnectionClass::Terminal
            && router.relay_caller_acts_for_owner(&subscriber.caller),
    );
    let mut previous_catalog_revision = None;
    let mut room_list_event_projection = RoomListEventProjection::default();
    let mut previous_relay_status = if resumed {
        Some(router.transport_relay_status_snapshot().await)
    } else {
        None
    };
    let mut previous_config_change_sequence = resumed.then(|| router.config_change_sequence());
    let mut previous_remote_machines =
        resumed.then(|| router.relay_remote_machines_snapshot(&subscriber.caller));
    let mut previous_remote_machines_change_sequence =
        resumed.then(|| router.remote_machines_change_sequence());
    let mut previous_provider_catalog = resumed
        .then(|| router.transport_provider_catalog_snapshot())
        .flatten();
    let mut previous_slices = resumed.then(|| router.transport_slices_snapshot());
    let mut list_due = if resumed {
        RoomListDue::resumed(RoomListSequences::read(&router))
    } else {
        RoomListDue::fresh()
    };
    let mut tick: u64 = 0;
    let mut last_room_list_refresh: Option<u64> = None;
    let mut last_remote_machine_discovery: Option<u64> = None;
    let mut next_heartbeat_at = Instant::now();
    loop {
        if router
            .admit_relay_stream(&client_public_key, subscriber.caller.client_id.as_deref())
            .is_err()
            || router.is_device_screen_locked(&subscriber.caller, subscriber.same_computer)
        {
            break;
        }
        for event in [
            passkey_prompts.next_event(&router),
            component_updates.next_event(),
        ]
        .into_iter()
        .flatten()
        {
            if emit_relay_event(
                &router,
                &outgoing_tx,
                &subscription_id,
                &client_public_key,
                &event_runtime,
                ROOM_LIST_SUBSCRIPTION_SCOPE,
                event,
            )
            .await
            .is_err()
            {
                return;
            }
        }
        let client_catalog_sequence = router.client_catalog_change_sequence();
        if previous_catalog_revision != Some(client_catalog_sequence) {
            previous_catalog_revision = Some(client_catalog_sequence);
            if emit_relay_event(
                &router,
                &outgoing_tx,
                &subscription_id,
                &client_public_key,
                &event_runtime,
                ROOM_LIST_SUBSCRIPTION_SCOPE,
                KernelEvent::ClientCatalogChanged {
                    revision: client_catalog_sequence,
                },
            )
            .await
            .is_err()
            {
                break;
            }
        }
        let list_sequences = RoomListSequences::read(&router);
        let config_change_sequence = router.config_change_sequence();
        let remote_machines_change_sequence = router.remote_machines_change_sequence();
        let room_list_refresh_due = !resumed
            && interval_due(
                tick,
                &mut last_room_list_refresh,
                RELAY_ROOM_LIST_INTERVAL_TICKS,
            );
        if list_due.read_due(list_sequences) || room_list_refresh_due {
            match router
                .room_list_full_snapshot(&subscriber.user_id, Some(&subscriber.caller))
                .await
            {
                Ok(snapshot) => {
                    list_due.sent(list_sequences);
                    for event in room_list_event_projection.project(snapshot) {
                        if emit_relay_event(
                            &router,
                            &outgoing_tx,
                            &subscription_id,
                            &client_public_key,
                            &event_runtime,
                            ROOM_LIST_SUBSCRIPTION_SCOPE,
                            event,
                        )
                        .await
                        .is_err()
                        {
                            return;
                        }
                    }
                }
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.relay_client",
                        "relay room-list inventory subscription failed to build snapshot",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                }
            }
        }
        let heartbeat_due = Instant::now() >= next_heartbeat_at;
        if heartbeat_due {
            if event_runtime.claim_heartbeat(
                &client_public_key,
                HeartbeatLane::Inventory,
                subscriber.heartbeat_interval,
            ) && emit_relay_event(
                &router,
                &outgoing_tx,
                &subscription_id,
                &client_public_key,
                &event_runtime,
                ROOM_LIST_SUBSCRIPTION_SCOPE,
                KernelEvent::Heartbeat {
                    session_id: ROOM_LIST_SENTINEL_ID.to_string(),
                },
            )
            .await
            .is_err()
            {
                break;
            }
            next_heartbeat_at = advance_relay_subscription_deadline(
                next_heartbeat_at,
                subscriber.heartbeat_interval,
            );
        }
        let config_changed = previous_config_change_sequence != Some(config_change_sequence);
        if config_changed || heartbeat_due {
            previous_config_change_sequence = Some(config_change_sequence);
            let status = router.transport_relay_status_snapshot().await;
            if previous_relay_status.as_ref() != Some(&status) {
                previous_relay_status = Some(status.clone());
                if emit_relay_event(
                    &router,
                    &outgoing_tx,
                    &subscription_id,
                    &client_public_key,
                    &event_runtime,
                    ROOM_LIST_SUBSCRIPTION_SCOPE,
                    KernelEvent::RelayStatusChanged { status },
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        }
        let remote_machines_changed =
            previous_remote_machines_change_sequence != Some(remote_machines_change_sequence);
        if remote_machines_changed
            || interval_due(
                tick,
                &mut last_remote_machine_discovery,
                RELAY_REMOTE_MACHINE_DISCOVERY_INTERVAL_TICKS,
            )
        {
            previous_remote_machines_change_sequence = Some(remote_machines_change_sequence);
            let inventory = router.relay_remote_machines_snapshot(&subscriber.caller);
            if previous_remote_machines.as_ref() != Some(&inventory) {
                previous_remote_machines = Some(inventory.clone());
                if emit_relay_event(
                    &router,
                    &outgoing_tx,
                    &subscription_id,
                    &client_public_key,
                    &event_runtime,
                    ROOM_LIST_SUBSCRIPTION_SCOPE,
                    KernelEvent::RemoteMachinesChanged {
                        machines: inventory.machines,
                        offline_machines: inventory.offline_machines,
                        directory: inventory.directory,
                    },
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        }
        if let Some(catalog) = router.transport_provider_catalog_snapshot() {
            if previous_provider_catalog.as_ref() != Some(&catalog) {
                previous_provider_catalog = Some(catalog.clone());
                if emit_relay_event(
                    &router,
                    &outgoing_tx,
                    &subscription_id,
                    &client_public_key,
                    &event_runtime,
                    ROOM_LIST_SUBSCRIPTION_SCOPE,
                    KernelEvent::ProviderCatalogChanged {
                        generated_at_ms: crate::session::unix_epoch_ms(),
                        catalog,
                    },
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        }
        let slices = router.transport_slices_snapshot();
        if previous_slices.as_ref() != Some(&slices) {
            previous_slices = Some(slices.clone());
            if emit_relay_event(
                &router,
                &outgoing_tx,
                &subscription_id,
                &client_public_key,
                &event_runtime,
                ROOM_LIST_SUBSCRIPTION_SCOPE,
                KernelEvent::SlicesChanged {
                    generated_at_ms: crate::session::unix_epoch_ms(),
                    slices,
                },
            )
            .await
            .is_err()
            {
                break;
            }
        }
        let wait_started = Instant::now();
        let wait_result = timeout(
            next_heartbeat_at
                .checked_duration_since(Instant::now())
                .unwrap_or(Duration::ZERO),
            async {
                tokio::select! {
                    _ = wait_for_relay_room_list_change(
                        router.wait_for_room_list_change_after(list_sequences.room_list),
                        router.wait_for_session_projection_change_after(
                            list_sequences.session_projection,
                        ),
                    ) => true,
                    // Popups and machine-name / inventory updates are pushed at once.
                    _ = router.wait_for_client_catalog_change_after(client_catalog_sequence) => false,
                    _ = router.wait_for_config_change_after(config_change_sequence) => false,
                    _ = router.wait_for_remote_machines_change_after(remote_machines_change_sequence) => false,
                    _ = passkey_prompts.changed(&router) => false,
                    _ = component_updates.changed() => false,
                    _ = wait_until_device_screen_locked(&router, &subscriber.caller, subscriber.same_computer) => false,
                }
            },
        )
        .await;
        let list_change_won = matches!(wait_result, Ok(true));
        if list_due.wait_ended(list_change_won, RoomListSequences::read(&router)) {
            sleep(Duration::from_millis(ROOM_LIST_ROW_COALESCE_MS)).await;
        }
        let elapsed_ticks =
            ((wait_started.elapsed().as_millis() as u64) / WATCH_INTERVAL_MS).max(1);
        tick = tick.wrapping_add(elapsed_ticks);
    }
}

async fn wait_for_relay_room_list_change(
    room_list_change: impl Future<Output = ()>,
    session_projection_change: impl Future<Output = ()>,
) {
    tokio::pin!(room_list_change);
    tokio::pin!(session_projection_change);
    tokio::select! {
        _ = &mut room_list_change => {}
        _ = &mut session_projection_change => {}
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::{
        await_relay_subscription_watch_with_heartbeats, relay_subscription_caller_user_id,
        relay_subscription_snapshot_reconciliation_interval, relay_subscription_task_key,
        relay_subscription_task_matches, remove_relay_subscription_task_by_relay_id,
        wait_for_relay_room_list_change, RelaySubscriptionTask, RelaySubscriptionTasks,
        ROOM_LIST_SENTINEL_ID, ROOM_LIST_SUBSCRIPTION_SCOPE,
    };

    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use tokio::sync::Mutex;
    use tokio::time::{sleep, Duration};

    #[test]
    fn interval_due_runs_within_one_interval_when_ticks_jump_over_every_multiple() {
        // A step of 7 never lands on a multiple of 150 before tick 1050.
        let (mut last, mut runs) = (None, Vec::new());
        for tick in (0..=1000u64).step_by(7) {
            if super::interval_due(tick, &mut last, 150) {
                runs.push(tick);
            }
        }
        assert_eq!(runs.first(), Some(&0));
        assert!(runs.len() >= 6, "runs: {runs:?}");
        for pair in runs.windows(2) {
            assert!(pair[1] - pair[0] < 150 + 7, "gap in {runs:?}");
        }
    }

    #[test]
    fn interval_due_does_not_double_run_when_ticks_hit_multiples_exactly() {
        for (step, interval) in [(50u64, 150u64), (1, 150), (50, 100)] {
            let (mut last, mut runs) = (None, Vec::new());
            for tick in (0..=600u64).step_by(step as usize) {
                if super::interval_due(tick, &mut last, interval) {
                    runs.push(tick);
                }
            }
            let expected: Vec<u64> = (0..=600).step_by(interval as usize).collect();
            assert_eq!(runs, expected, "step {step} interval {interval}");
        }
    }

    #[test]
    fn interval_due_keeps_running_when_the_tick_wraps() {
        let mut tick = u64::MAX - 40;
        let mut last = None;
        let mut runs = 0;
        for _ in 0..600 {
            if super::interval_due(tick, &mut last, 150) {
                runs += 1;
            }
            tick = tick.wrapping_add(1);
        }
        assert_eq!(
            runs, 4,
            "first check plus one per 150 ticks across the wrap"
        );
    }

    #[test]
    fn relay_subscription_inventory_uses_authenticated_caller_user() {
        let identity = chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "realm-1".to_string(),
            subject: "client-1".to_string(),
            subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
            expires_at_ms: u64::MAX,
            token_id: Some("token-1".to_string()),
            user_id: Some("cloud-user-1".to_string()),
            public_key_thumbprint: None,
        };

        assert_eq!(
            relay_subscription_caller_user_id(Some(&identity)),
            "cloud-user-1"
        );
        assert_eq!(
            relay_subscription_caller_user_id(None),
            crate::session::DEFAULT_LOCAL_USER_ID
        );
    }

    #[tokio::test]
    async fn relay_room_list_wakes_for_either_projection_source() {
        tokio::time::timeout(
            Duration::from_secs(1),
            wait_for_relay_room_list_change(std::future::ready(()), std::future::pending::<()>()),
        )
        .await
        .expect("room-list changes should wake relay inventory projection");

        tokio::time::timeout(
            Duration::from_secs(1),
            wait_for_relay_room_list_change(std::future::pending::<()>(), std::future::ready(())),
        )
        .await
        .expect("session projection changes should wake relay inventory projection");
    }

    #[tokio::test]
    async fn stalled_relay_watch_does_not_starve_attachment_heartbeats() {
        let heartbeat_count = Arc::new(AtomicUsize::new(0));
        let mut next_heartbeat_at = std::time::Instant::now();
        let result = await_relay_subscription_watch_with_heartbeats(
            async {
                sleep(Duration::from_millis(30)).await;
                "watch-complete"
            },
            &mut next_heartbeat_at,
            Duration::from_millis(5),
            {
                let heartbeat_count = Arc::clone(&heartbeat_count);
                move || {
                    let heartbeat_count = Arc::clone(&heartbeat_count);
                    async move {
                        heartbeat_count.fetch_add(1, Ordering::SeqCst);
                    }
                }
            },
        )
        .await;

        assert_eq!(result, "watch-complete");
        assert!(heartbeat_count.load(Ordering::SeqCst) > 0);
    }

    #[tokio::test]
    async fn ready_relay_watch_does_not_win_over_due_attachment_heartbeat() {
        let heartbeat_count = Arc::new(AtomicUsize::new(0));
        let mut next_heartbeat_at = std::time::Instant::now();
        let result = await_relay_subscription_watch_with_heartbeats(
            async { "watch-complete" },
            &mut next_heartbeat_at,
            Duration::from_millis(5),
            {
                let heartbeat_count = Arc::clone(&heartbeat_count);
                move || {
                    let heartbeat_count = Arc::clone(&heartbeat_count);
                    async move {
                        heartbeat_count.fetch_add(1, Ordering::SeqCst);
                    }
                }
            },
        )
        .await;

        assert_eq!(result, "watch-complete");
        assert_eq!(heartbeat_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn relay_subscription_tasks_with_one_attachment_can_coexist() {
        let tasks: RelaySubscriptionTasks = Arc::new(Mutex::new(BTreeMap::new()));
        let first_key =
            relay_subscription_task_key("session-1", "attachment-1", None, "relay-subscription-1");
        let second_key =
            relay_subscription_task_key("session-1", "attachment-1", None, "relay-subscription-2");
        assert_ne!(first_key, second_key);

        let first_handle = tokio::spawn(async {
            sleep(Duration::from_secs(60)).await;
        });
        tasks.lock().await.insert(
            first_key.clone(),
            RelaySubscriptionTask {
                display_id: None,
                display_pump: None,
                _terminal_lease: None,
                relay_subscription_id: "relay-subscription-1".to_string(),
                client_public_key: "client-public-key-1".to_string(),
                resource_watch: None,
                handle: first_handle,
            },
        );

        let second_handle = tokio::spawn(async {
            sleep(Duration::from_secs(60)).await;
        });
        tasks.lock().await.insert(
            second_key,
            RelaySubscriptionTask {
                display_id: None,
                display_pump: None,
                _terminal_lease: None,
                relay_subscription_id: "relay-subscription-2".to_string(),
                client_public_key: "client-public-key-2".to_string(),
                resource_watch: None,
                handle: second_handle,
            },
        );
        assert_eq!(tasks.lock().await.len(), 2);

        let removed =
            remove_relay_subscription_task_by_relay_id(&tasks, "relay-subscription-2").await;
        assert!(removed.is_some());
        assert_eq!(tasks.lock().await.len(), 1);
        assert_eq!(
            tasks
                .lock()
                .await
                .get(&first_key)
                .map(|task| task.relay_subscription_id.as_str()),
            Some("relay-subscription-1")
        );
        tasks.lock().await.get(&first_key).unwrap().handle.abort();
    }

    #[test]
    fn room_list_tasks_are_owned_by_relay_subscription() {
        let first_key = relay_subscription_task_key(
            ROOM_LIST_SENTINEL_ID,
            ROOM_LIST_SENTINEL_ID,
            Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
            "relay-subscription-1",
        );
        let second_key = relay_subscription_task_key(
            ROOM_LIST_SENTINEL_ID,
            ROOM_LIST_SENTINEL_ID,
            Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
            "relay-subscription-2",
        );
        assert_ne!(first_key, second_key);
    }

    #[tokio::test]
    async fn relay_subscription_task_reuse_requires_same_client_public_key() {
        let handle = tokio::spawn(async {
            sleep(Duration::from_secs(60)).await;
        });
        let task = RelaySubscriptionTask {
            display_id: None,
            display_pump: None,
            _terminal_lease: None,
            relay_subscription_id: "relay-subscription-1".to_string(),
            client_public_key: "client-public-key-1".to_string(),
            resource_watch: None,
            handle,
        };

        assert!(relay_subscription_task_matches(
            &task,
            "relay-subscription-1",
            "client-public-key-1",
        ));
        assert!(
            !relay_subscription_task_matches(&task, "relay-subscription-1", "client-public-key-2",),
            "browser event-socket reconnects can reuse the relay subscription id with a fresh client keypair"
        );
        task.handle.abort();
    }

    #[test]
    fn relay_subscription_snapshot_reconciliation_backs_off_to_30_seconds() {
        assert_eq!(
            relay_subscription_snapshot_reconciliation_interval(),
            Duration::from_secs(30),
            "quiet relay subscriptions should reconcile snapshots every 30 s, not every 2 s"
        );
    }
}
