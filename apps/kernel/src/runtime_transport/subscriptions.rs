// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::future::Future;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

#[cfg(test)]
use crate::error::DaemonError;
use crate::local::{RelayStatus, RemoteMachineInventory};
use crate::runtime::event_log::{LoggedEvent, ReplayGap, ReplayOutcome};
use crate::runtime::projection::SessionSnapshotProjection;
use crate::runtime::router::CommandRouter;
#[cfg(test)]
use crate::terminal::TerminalOutputRecord;
use crate::transport::kernel_protocol::{
    event_is_relevant_to_attachment, event_session_id, event_stream_id_for_event,
    kernel_event_trace_payload, subscription_event_stream_id, KernelEvent, KernelOutgoingFrame,
    KernelSubscriptionScope, RoomListEventProjection, ROOM_LIST_SENTINEL_ID,
    ROOM_LIST_SUBSCRIPTION_SCOPE,
};

use crate::transport::agent_turn_feed::AgentTurnFeed;
use crate::transport::component_update_feed::ComponentUpdateFeed;
use crate::transport::home_audit_feed::HomeAuditFeed;
use crate::transport::passkey_prompt_feed::PasskeyPromptFeed;

use super::outgoing::{try_send_outgoing_frame, KernelOutgoingSender};
use super::{
    interval_due, ConnectionCloseCommand, KernelSubscription, KernelTransportRuntime,
    HEARTBEAT_INTERVAL_TICKS, RELAY_DISCOVERY_INTERVAL_TICKS, ROOM_LIST_INTERVAL_TICKS,
    ROOM_LIST_ROW_COALESCE_MS, SESSION_SNAPSHOT_RECONCILIATION_INTERVAL_TICKS, WATCH_INTERVAL_MS,
};

pub(super) async fn run_subscription_loop(
    router: Arc<CommandRouter>,
    runtime: Arc<KernelTransportRuntime>,
    outgoing_tx: KernelOutgoingSender,
    close_tx: mpsc::UnboundedSender<ConnectionCloseCommand>,
    close_requested: Arc<AtomicBool>,
    subscription: KernelSubscription,
) {
    if subscription.subscription_scope == KernelSubscriptionScope::RoomList {
        run_room_list_subscription_loop(
            subscription.heartbeat_interval,
            router,
            runtime,
            outgoing_tx,
            close_tx,
            close_requested,
            subscription.connection_class,
        )
        .await;
        return;
    }
    let for_agent = subscription.connection_class.is_agent();
    let (mut passkey_prompts, mut component_updates) =
        local_owner_feeds(subscription.connection_class, &router);
    let mut previous_catalog_revision = None;
    let mut previous_snapshot: Option<SessionSnapshotProjection> = None;
    // MP-08 / MP-10 / MP-11: reconnect rebuilds this disposable journal cursor.
    let mut skill_cursor = crate::skill::watch::SkillWatchCursor::default();
    let mut last_workflow_design_sequence = 0_u64;
    let mut last_snapshot_projection_sequence: Option<u64> = None;
    let mut next_snapshot_reconciliation_at = Instant::now();
    let mut next_heartbeat_at = Instant::now();
    let mut agent_turns = AgentTurnFeed::default();
    let mut home_audit = HomeAuditFeed::new(&router);
    let event_stream_id =
        subscription_event_stream_id(&subscription.session_id, &subscription.attachment_id);

    loop {
        for event in [
            passkey_prompts.next_event(&router),
            component_updates.next_event(),
        ]
        .into_iter()
        .flatten()
        {
            if !emit_kernel_event(
                &runtime,
                &outgoing_tx,
                &close_tx,
                &close_requested,
                event,
                Some(&event_stream_id),
                Some(&subscription.session_id),
                Some(&subscription.attachment_id),
            )
            .await
            {
                return;
            }
        }
        let client_catalog_sequence = router.client_catalog_change_sequence();
        if previous_catalog_revision != Some(client_catalog_sequence) {
            previous_catalog_revision = Some(client_catalog_sequence);
            if !emit_kernel_event(
                &runtime,
                &outgoing_tx,
                &close_tx,
                &close_requested,
                KernelEvent::ClientCatalogChanged {
                    revision: client_catalog_sequence,
                },
                Some(&event_stream_id),
                Some(&subscription.session_id),
                Some(&subscription.attachment_id),
            )
            .await
            {
                break;
            }
        }
        let terminal_attachment_change_sequence = router.terminal_attachment_change_sequence(
            &subscription.session_id,
            &subscription.attachment_id,
        );
        let terminal_session_change_sequence =
            router.terminal_session_change_sequence(&subscription.session_id);
        let session_projection_change_sequence =
            router.session_projection_session_change_sequence(&subscription.session_id);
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
        let Some(watch_result) = await_subscription_work_with_heartbeats(
            router.relay_watch_subscription_state(
                &subscription.session_id,
                &subscription.attachment_id,
                should_check_snapshot,
                previous_snapshot_for_watch,
                last_workflow_design_sequence,
            ),
            &mut next_heartbeat_at,
            subscription.heartbeat_interval,
            || {
                emit_kernel_event(
                    &runtime,
                    &outgoing_tx,
                    &close_tx,
                    &close_requested,
                    KernelEvent::Heartbeat {
                        session_id: subscription.session_id.clone(),
                    },
                    Some(&event_stream_id),
                    Some(&subscription.session_id),
                    Some(&subscription.attachment_id),
                )
            },
        )
        .await
        else {
            break;
        };
        if should_check_snapshot {
            last_snapshot_projection_sequence = Some(session_projection_change_sequence);
            next_snapshot_reconciliation_at =
                Instant::now() + subscription_snapshot_reconciliation_interval();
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
                        let events = crate::runtime_transport::session_projection_events(
                            &snapshot,
                            previous_snapshot.as_ref(),
                            !workflow_run_updates.is_empty(),
                        );
                        agent_turns.observe_snapshot(&snapshot);
                        previous_snapshot = Some(snapshot);
                        events
                    })
                    .unwrap_or_default();
                for event in projection_events {
                    let event = if for_agent { event.for_agent() } else { event };
                    if !emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        event,
                        Some(&event_stream_id),
                        Some(&subscription.session_id),
                        Some(&subscription.attachment_id),
                    )
                    .await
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
                    .skill_subscription_events(
                        &subscription.session_id,
                        &subscription.attachment_id,
                        skill_cursor.clone(),
                    )
                    .await
                {
                    Ok((next, changes)) => {
                        for change in changes {
                            if !emit_kernel_event(
                                &runtime,
                                &outgoing_tx,
                                &close_tx,
                                &close_requested,
                                KernelEvent::SkillsChanged {
                                    session_id: subscription.session_id.clone(),
                                    change,
                                },
                                Some(&event_stream_id),
                                Some(&subscription.session_id),
                                Some(&subscription.attachment_id),
                            )
                            .await
                            {
                                return;
                            }
                        }
                        skill_cursor = next;
                    }
                    Err(error) => crate::logging::warn_with_fields(
                        "skills.v2.watch",
                        "Skills event projection requires retry",
                        serde_json::json!({"session_id": subscription.session_id, "error": error.to_string()}),
                    ),
                }
                if !records.is_empty()
                    && !emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        KernelEvent::TerminalOutput { records },
                        Some(&event_stream_id),
                        Some(&subscription.session_id),
                        Some(&subscription.attachment_id),
                    )
                    .await
                {
                    break;
                }
                if !notices.is_empty()
                    && !emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        KernelEvent::RuntimeNotices { notices },
                        Some(&event_stream_id),
                        Some(&subscription.session_id),
                        Some(&subscription.attachment_id),
                    )
                    .await
                {
                    break;
                }
                for completion in completions {
                    if let Some(agent_id) = completion.agent_id.as_deref() {
                        agent_turns.mark_changed(agent_id);
                    }
                    if !emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        KernelEvent::AssistantMessageCompleted {
                            session_id: completion.session_id,
                            provider_run_id: completion.provider_run_id,
                            agent_id: completion.agent_id,
                            recipient_attachment_ids: completion.recipient_attachment_ids,
                            message_id: completion.message_id,
                            completed_at_ms: completion.completed_at_ms,
                        },
                        Some(&event_stream_id),
                        Some(&subscription.session_id),
                        Some(&subscription.attachment_id),
                    )
                    .await
                    {
                        break;
                    }
                }
                for workflow_event in workflow_design_events {
                    last_workflow_design_sequence =
                        last_workflow_design_sequence.max(workflow_event.kernel_sequence);
                    if !emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        KernelEvent::WorkflowDesignOp {
                            design_op: workflow_event,
                        },
                        Some(&event_stream_id),
                        Some(&subscription.session_id),
                        Some(&subscription.attachment_id),
                    )
                    .await
                    {
                        break;
                    }
                }
                for workflow_run in workflow_run_updates {
                    if !emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        KernelEvent::WorkflowRunUpdated {
                            session_id: subscription.session_id.clone(),
                            workflow_run: Box::new(workflow_run),
                        },
                        Some(&event_stream_id),
                        Some(&subscription.session_id),
                        Some(&subscription.attachment_id),
                    )
                    .await
                    {
                        break;
                    }
                }
                let Some(feed_events) = await_subscription_work_with_heartbeats(
                    async {
                        let mut events = agent_turns.flush(&router, &subscription.session_id).await;
                        events.extend(
                            home_audit
                                .next_events(
                                    &router,
                                    &subscription.session_id,
                                    &subscription.attachment_id,
                                    agent_turns.session_agents(),
                                )
                                .await,
                        );
                        events
                    },
                    &mut next_heartbeat_at,
                    subscription.heartbeat_interval,
                    || {
                        emit_kernel_event(
                            &runtime,
                            &outgoing_tx,
                            &close_tx,
                            &close_requested,
                            KernelEvent::Heartbeat {
                                session_id: subscription.session_id.clone(),
                            },
                            Some(&event_stream_id),
                            Some(&subscription.session_id),
                            Some(&subscription.attachment_id),
                        )
                    },
                )
                .await
                else {
                    break;
                };
                for event in feed_events {
                    if !emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        event,
                        Some(&event_stream_id),
                        Some(&subscription.session_id),
                        Some(&subscription.attachment_id),
                    )
                    .await
                    {
                        return;
                    }
                }

                if Instant::now() >= next_heartbeat_at {
                    if !emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        KernelEvent::Heartbeat {
                            session_id: subscription.session_id.clone(),
                        },
                        Some(&event_stream_id),
                        Some(&subscription.session_id),
                        Some(&subscription.attachment_id),
                    )
                    .await
                    {
                        break;
                    }
                    next_heartbeat_at = advance_subscription_deadline(
                        next_heartbeat_at,
                        subscription.heartbeat_interval,
                    );
                }
            }
            WatchResult::Unavailable(message) => {
                let _ = emit_kernel_event(
                    &runtime,
                    &outgoing_tx,
                    &close_tx,
                    &close_requested,
                    KernelEvent::SessionUnavailable {
                        session_id: subscription.session_id.clone(),
                        message,
                    },
                    Some(&event_stream_id),
                    Some(&subscription.session_id),
                    Some(&subscription.attachment_id),
                )
                .await;
                break;
            }
        }

        let _ = timeout(
            next_subscription_wait_duration(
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
                        &subscription.session_id,
                        &subscription.attachment_id,
                        terminal_attachment_change_sequence
                    ) => {}
                    _ = router.wait_for_terminal_session_change_after(
                        &subscription.session_id,
                        terminal_session_change_sequence
                    ) => {}
                    _ = router.wait_for_session_projection_session_change_after(
                        &subscription.session_id,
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
                }
            },
        )
        .await;
    }
}

/// What a local subscription gets as its connection's user. Local subscriptions follow Cloud
/// link/unlink through the current projection, and the local token is the owner's own terminal.
fn local_owner_feeds(
    connection_class: crate::local::KernelConnectionClass,
    router: &CommandRouter,
) -> (PasskeyPromptFeed, ComponentUpdateFeed) {
    (
        PasskeyPromptFeed::new_local(connection_class, router),
        ComponentUpdateFeed::new(
            router,
            connection_class == crate::local::KernelConnectionClass::Terminal,
        ),
    )
}

pub(super) fn subscription_heartbeat_interval() -> Duration {
    Duration::from_millis(WATCH_INTERVAL_MS * HEARTBEAT_INTERVAL_TICKS)
}

fn subscription_snapshot_reconciliation_interval() -> Duration {
    Duration::from_millis(WATCH_INTERVAL_MS * SESSION_SNAPSHOT_RECONCILIATION_INTERVAL_TICKS)
}

fn next_subscription_wait_duration(
    next_heartbeat_at: Instant,
    next_snapshot_reconciliation_at: Instant,
) -> Duration {
    next_heartbeat_at
        .min(next_snapshot_reconciliation_at)
        .checked_duration_since(Instant::now())
        .unwrap_or(Duration::ZERO)
}

fn advance_subscription_deadline(mut deadline: Instant, interval: Duration) -> Instant {
    let now = Instant::now();
    while deadline <= now {
        deadline += interval;
    }
    deadline
}

pub(crate) async fn await_subscription_work_with_heartbeats<F, T, Emit, EmitFuture>(
    work: F,
    next_heartbeat_at: &mut Instant,
    heartbeat_interval: Duration,
    mut emit_heartbeat: Emit,
) -> Option<T>
where
    F: Future<Output = T>,
    Emit: FnMut() -> EmitFuture,
    EmitFuture: Future<Output = bool>,
{
    tokio::pin!(work);
    loop {
        if Instant::now() >= *next_heartbeat_at {
            if !emit_heartbeat().await {
                return None;
            }
            *next_heartbeat_at =
                advance_subscription_deadline(*next_heartbeat_at, heartbeat_interval);
            continue;
        }
        let heartbeat_wait = next_heartbeat_at
            .checked_duration_since(Instant::now())
            .unwrap_or(Duration::ZERO);
        tokio::select! {
            result = &mut work => return Some(result),
            _ = sleep(heartbeat_wait) => {
                if !emit_heartbeat().await {
                    return None;
                }
                *next_heartbeat_at =
                    advance_subscription_deadline(*next_heartbeat_at, heartbeat_interval);
            }
        }
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;
#[cfg(test)]
mod workflow_run_updates;

#[cfg(test)]
fn build_session_snapshot(
    app: &mut crate::app::DaemonApp,
    session_id: &str,
    attachment_owner_user_id: &str,
) -> Result<SessionSnapshotProjection, DaemonError> {
    let snapshot = SessionSnapshotProjection::from_daemon_app_for_user(
        app,
        session_id,
        0,
        Some(attachment_owner_user_id),
    )?;
    snapshot.redacted_for_user(attachment_owner_user_id, &app.durable_state_store())
}

pub(crate) use crate::runtime::state::terminal_subscription_runtime::WatchResult;

#[cfg(test)]
pub(crate) fn watch_subscription_state(
    app: &mut crate::app::DaemonApp,
    session_id: &str,
    attachment_id: &str,
    should_check_snapshot: bool,
    previous_snapshot: Option<SessionSnapshotProjection>,
    last_workflow_design_sequence: u64,
) -> WatchResult {
    let attachment = if let Ok(attachment) = crate::app::KernelSessionReadService::new(app)
        .ensure_attachment_in_session(session_id, attachment_id)
    {
        attachment
    } else {
        return WatchResult::Unavailable("Current session is no longer available.".to_string());
    };
    let attachment_owner_user_id = attachment.owner_user_id().to_string();

    let records = match crate::app::provider_output::pump_terminal_output_for_attachment(
        app,
        session_id,
        attachment_id,
    ) {
        Ok(records) => records,
        Err(DaemonError::NoActiveProviderRun { .. }) => Vec::new(),
        Err(DaemonError::SessionNotFound { .. })
        | Err(DaemonError::AttachmentNotFound { .. })
        | Err(DaemonError::AttachmentNotInSession { .. }) => {
            return WatchResult::Unavailable("Current session is no longer available.".to_string());
        }
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.runtime_transport",
                "kernel event loop failed to pump terminal output",
                serde_json::json!({
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "error": error.to_string(),
                }),
            );
            Vec::new()
        }
    };

    let notices = app
        .terminal_mut()
        .drain_notice_records(session_id, attachment_id);
    let completions = app
        .terminal_mut()
        .drain_completion_records(session_id, attachment_id);
    let workflow_run_updates = match workflow_run_updates::drain_visible_workflow_run_updates(
        app,
        session_id,
        attachment_id,
        &attachment_owner_user_id,
    ) {
        Ok(updates) => updates,
        Err(_) => {
            return WatchResult::Unavailable(
                "Workflow history is currently unavailable.".to_string(),
            );
        }
    };
    let workflow_design_events = app.workflow_design_event_store().events_since(
        session_id,
        last_workflow_design_sequence,
        attachment_id,
    );
    let snapshot = if should_check_snapshot {
        match build_session_snapshot(app, session_id, &attachment_owner_user_id) {
            Ok(snapshot) => {
                if previous_snapshot.as_ref() != Some(&snapshot) {
                    Box::new(Some(snapshot))
                } else {
                    Box::new(None)
                }
            }
            Err(DaemonError::SessionNotFound { .. }) => {
                return WatchResult::Unavailable(
                    "Current session is no longer available.".to_string(),
                );
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.runtime_transport",
                    "kernel event loop failed to build session snapshot",
                    serde_json::json!({
                        "session_id": session_id,
                        "attachment_id": attachment_id,
                        "error": error.to_string(),
                    }),
                );
                Box::new(None)
            }
        }
    } else {
        Box::new(None)
    };

    WatchResult::Ok {
        records,
        notices,
        completions,
        workflow_design_events,
        workflow_run_updates,
        snapshot,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing emit_kernel_event operation signature and explicit context arguments"
)]
async fn emit_kernel_event(
    runtime: &Arc<KernelTransportRuntime>,
    outgoing_tx: &KernelOutgoingSender,
    close_tx: &mpsc::UnboundedSender<ConnectionCloseCommand>,
    close_requested: &Arc<AtomicBool>,
    event: KernelEvent,
    event_stream_id: Option<&str>,
    session_id: Option<&str>,
    attachment_id: Option<&str>,
) -> bool {
    let stream_id = event_stream_id
        .map(str::to_string)
        .or_else(|| event_stream_id_for_event(&event, session_id));
    let persist = !matches!(stream_id.as_deref(), Some(ROOM_LIST_SUBSCRIPTION_SCOPE))
        && !matches!(
            &event,
            KernelEvent::Heartbeat { .. } | KernelEvent::KernelBrowserFrame { .. }
        );
    let event_id = if !persist {
        match runtime.event_log.next_event_id() {
            Ok(event_id) => event_id,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.runtime_transport",
                    "failed to reserve kernel event id",
                    serde_json::json!({
                        "stream_id": stream_id.as_deref().unwrap_or("daemon"),
                        "error": error.to_string(),
                    }),
                );
                return false;
            }
        }
    } else if let Some(stream_id) = stream_id.as_deref() {
        match runtime
            .event_log
            .append(stream_id.to_string(), event.clone())
            .await
        {
            Ok(logged) => logged.event_id,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.runtime_transport",
                    "failed to reserve kernel event id",
                    serde_json::json!({
                        "stream_id": stream_id,
                        "error": error.to_string(),
                    }),
                );
                return false;
            }
        }
    } else {
        match runtime.event_log.append("daemon", event.clone()).await {
            Ok(logged) => logged.event_id,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.runtime_transport",
                    "failed to reserve kernel event id",
                    serde_json::json!({
                        "stream_id": "daemon",
                        "error": error.to_string(),
                    }),
                );
                return false;
            }
        }
    };
    if let Some(trace_session_id) = event_session_id(&event).or(session_id) {
        crate::debug_trace::record_terminal_turn(
            trace_session_id,
            "kernel_event_emit",
            kernel_event_trace_payload(event_id, &event),
        );
    }
    runtime.transport_health.record_emitted_event();
    try_send_outgoing_frame(
        outgoing_tx,
        close_tx,
        close_requested,
        &runtime.transport_health,
        KernelOutgoingFrame::Event {
            event_id,
            kernel: None,
            event: Box::new(event),
        },
        session_id,
        attachment_id,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReplaySubscriptionResult {
    NoCursor,
    Complete,
    Gap(ReplayGap),
    Overflow,
}

pub(super) async fn replay_recent_events(
    runtime: &Arc<KernelTransportRuntime>,
    outgoing_tx: &KernelOutgoingSender,
    close_tx: &mpsc::UnboundedSender<ConnectionCloseCommand>,
    close_requested: &Arc<AtomicBool>,
    session_id: &str,
    attachment_id: &str,
    resume_from_event_id: Option<u64>,
) -> ReplaySubscriptionResult {
    let Some(cursor) = resume_from_event_id else {
        return ReplaySubscriptionResult::NoCursor;
    };
    let stream_id = subscription_event_stream_id(session_id, attachment_id);
    let replay = runtime.event_log.replay_after(&stream_id, cursor).await;

    let events = match replay {
        ReplayOutcome::Replayed(events) => events,
        ReplayOutcome::Gap(gap) => {
            runtime.transport_health.record_replay_gap();
            let _ = emit_kernel_event(
                runtime,
                outgoing_tx,
                close_tx,
                close_requested,
                KernelEvent::ReplayGap {
                    session_id: session_id.to_string(),
                    requested_from_event_id: gap.requested_from_event_id,
                    first_retained_event_id: gap.first_retained_event_id,
                    latest_event_id: gap.latest_event_id,
                    message: "Replay cursor is outside the retained kernel event window; refresh the session projection.".to_string(),
                },
                Some(&stream_id),
                Some(session_id),
                Some(attachment_id),
            )
            .await;
            return ReplaySubscriptionResult::Gap(gap);
        }
    };

    for persisted in compact_replay_events(events) {
        if !event_is_relevant_to_attachment(&persisted.event, attachment_id) {
            continue;
        }
        if !try_send_outgoing_frame(
            outgoing_tx,
            close_tx,
            close_requested,
            &runtime.transport_health,
            KernelOutgoingFrame::Event {
                event_id: persisted.event_id,
                kernel: None,
                event: Box::new(persisted.event.clone()),
            },
            Some(session_id),
            Some(attachment_id),
        ) {
            return ReplaySubscriptionResult::Overflow;
        }
    }

    if !try_send_outgoing_frame(
        outgoing_tx,
        close_tx,
        close_requested,
        &runtime.transport_health,
        KernelOutgoingFrame::Event {
            kernel: None,
            event_id: match runtime
                .event_log
                .append(
                    stream_id,
                    KernelEvent::TransportResumed {
                        session_id: session_id.to_string(),
                        resumed_from_event_id: Some(cursor),
                    },
                )
                .await
            {
                Ok(logged) => logged.event_id,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.runtime_transport",
                        "failed to reserve transport-resumed event id",
                        serde_json::json!({
                            "session_id": session_id,
                            "attachment_id": attachment_id,
                            "error": error.to_string(),
                        }),
                    );
                    return ReplaySubscriptionResult::Overflow;
                }
            },
            event: Box::new(KernelEvent::TransportResumed {
                session_id: session_id.to_string(),
                resumed_from_event_id: Some(cursor),
            }),
        },
        Some(session_id),
        Some(attachment_id),
    ) {
        return ReplaySubscriptionResult::Overflow;
    }
    ReplaySubscriptionResult::Complete
}

fn compact_replay_events(events: Vec<LoggedEvent<KernelEvent>>) -> Vec<LoggedEvent<KernelEvent>> {
    let latest_session_snapshot_event_id =
        events.iter().rev().find_map(|event| match event.event {
            KernelEvent::SessionSnapshot { .. } => Some(event.event_id),
            _ => None,
        });

    events
        .into_iter()
        .filter(|event| match &event.event {
            KernelEvent::TransportResumed { .. } => false,
            KernelEvent::SessionSnapshot { .. } => {
                latest_session_snapshot_event_id == Some(event.event_id)
            }
            _ => true,
        })
        .collect()
}

#[expect(
    clippy::too_many_arguments,
    reason = "The connection's parts, the attachment and who is connected"
)]
pub(super) async fn emit_replay_gap_snapshot(
    router: &Arc<CommandRouter>,
    runtime: &Arc<KernelTransportRuntime>,
    outgoing_tx: &KernelOutgoingSender,
    close_tx: &mpsc::UnboundedSender<ConnectionCloseCommand>,
    close_requested: &Arc<AtomicBool>,
    session_id: &str,
    attachment_id: &str,
    connection_class: crate::local::KernelConnectionClass,
) {
    let event_stream_id = subscription_event_stream_id(session_id, attachment_id);
    let snapshot = router.session_snapshot_projection_for_attachment(
        session_id,
        attachment_id,
        router.session_projection_change_sequence(),
    );
    match snapshot {
        Ok(projection) => {
            let event = KernelEvent::SessionSnapshot {
                room_workflows: projection.room_workflows,
                session: Box::new(projection.session.without_room_workflow_details()),
                provider_run: Box::new(
                    projection
                        .provider_run
                        .map(crate::provider::PublicProviderRun::from),
                ),
                agent_activity: Box::new(projection.agent_activity),
                agent_activity_revision: projection.metadata.last_event_id,
            };
            let _ = emit_kernel_event(
                runtime,
                outgoing_tx,
                close_tx,
                close_requested,
                if connection_class.is_agent() {
                    event.for_agent()
                } else {
                    event
                },
                Some(&event_stream_id),
                Some(session_id),
                Some(attachment_id),
            )
            .await;
        }
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.runtime_transport",
                "kernel replay gap snapshot failed",
                serde_json::json!({
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

async fn run_room_list_subscription_loop(
    heartbeat_interval: Duration,
    router: Arc<CommandRouter>,
    runtime: Arc<KernelTransportRuntime>,
    outgoing_tx: KernelOutgoingSender,
    close_tx: mpsc::UnboundedSender<ConnectionCloseCommand>,
    close_requested: Arc<AtomicBool>,
    connection_class: crate::local::KernelConnectionClass,
) {
    let (mut passkey_prompts, mut component_updates) = local_owner_feeds(connection_class, &router);
    let mut previous_catalog_revision = None;
    let mut room_list_event_projection = RoomListEventProjection::default();
    let mut previous_relay_status: Option<RelayStatus> = None;
    let mut previous_config_change_sequence: Option<u64> = None;
    let mut previous_remote_machines: Option<RemoteMachineInventory> = None;
    let mut previous_remote_machines_change_sequence: Option<u64> = None;
    // This client follows the machine list: the relay connector keeps it fresh meanwhile.
    let _remote_machines_watch = router.watch_remote_machines();
    let mut previous_provider_catalog = None;
    let mut previous_slices = None;
    let mut inventory_dirty = true;
    let mut tick: u64 = 0;
    let mut last_room_list_refresh: Option<u64> = None;
    let mut last_remote_machine_discovery: Option<u64> = None;
    let mut next_heartbeat_at = Instant::now();
    let mut next_relay_status_at = Instant::now();
    loop {
        for event in [
            passkey_prompts.next_event(&router),
            component_updates.next_event(),
        ]
        .into_iter()
        .flatten()
        {
            if !emit_kernel_event(
                &runtime,
                &outgoing_tx,
                &close_tx,
                &close_requested,
                event,
                Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                None,
                None,
            )
            .await
            {
                return;
            }
        }
        let client_catalog_sequence = router.client_catalog_change_sequence();
        if previous_catalog_revision != Some(client_catalog_sequence) {
            previous_catalog_revision = Some(client_catalog_sequence);
            if !emit_kernel_event(
                &runtime,
                &outgoing_tx,
                &close_tx,
                &close_requested,
                KernelEvent::ClientCatalogChanged {
                    revision: client_catalog_sequence,
                },
                Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                None,
                None,
            )
            .await
            {
                break;
            }
        }
        let room_list_change_sequence = router.room_list_change_sequence();
        let session_projection_change_sequence = router.session_projection_change_sequence();
        let config_change_sequence = router.config_change_sequence();
        let remote_machines_change_sequence = router.remote_machines_change_sequence();
        let room_list_refresh_due =
            interval_due(tick, &mut last_room_list_refresh, ROOM_LIST_INTERVAL_TICKS);
        if inventory_dirty || room_list_refresh_due {
            let Some(snapshot_result) = await_subscription_work_with_heartbeats(
                router.room_list_snapshot(crate::session::DEFAULT_LOCAL_USER_ID, None),
                &mut next_heartbeat_at,
                heartbeat_interval,
                || {
                    emit_kernel_event(
                        &runtime,
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        KernelEvent::Heartbeat {
                            session_id: ROOM_LIST_SENTINEL_ID.to_string(),
                        },
                        Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                        None,
                        None,
                    )
                },
            )
            .await
            else {
                break;
            };
            match snapshot_result {
                Ok(snapshot) => {
                    inventory_dirty = false;
                    for event in room_list_event_projection.project(snapshot) {
                        if !emit_kernel_event(
                            &runtime,
                            &outgoing_tx,
                            &close_tx,
                            &close_requested,
                            event,
                            Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                            None,
                            None,
                        )
                        .await
                        {
                            return;
                        }
                    }
                }
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.runtime_transport",
                        "kernel room-list inventory subscription failed to build snapshot",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                }
            }
        }
        if Instant::now() >= next_heartbeat_at {
            if !emit_kernel_event(
                &runtime,
                &outgoing_tx,
                &close_tx,
                &close_requested,
                KernelEvent::Heartbeat {
                    session_id: ROOM_LIST_SENTINEL_ID.to_string(),
                },
                Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                None,
                None,
            )
            .await
            {
                break;
            }
            next_heartbeat_at =
                advance_subscription_deadline(next_heartbeat_at, heartbeat_interval);
        }
        let config_changed = previous_config_change_sequence != Some(config_change_sequence);
        if config_changed || Instant::now() >= next_relay_status_at {
            previous_config_change_sequence = Some(config_change_sequence);
            let status = router.transport_relay_status_snapshot().await;
            if previous_relay_status.as_ref() != Some(&status) {
                previous_relay_status = Some(status.clone());
                if !emit_kernel_event(
                    &runtime,
                    &outgoing_tx,
                    &close_tx,
                    &close_requested,
                    KernelEvent::RelayStatusChanged { status },
                    Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                    None,
                    None,
                )
                .await
                {
                    break;
                }
            }
            if Instant::now() >= next_relay_status_at {
                next_relay_status_at =
                    advance_subscription_deadline(next_relay_status_at, heartbeat_interval);
            }
        }
        let remote_machines_changed =
            previous_remote_machines_change_sequence != Some(remote_machines_change_sequence);
        if remote_machines_changed
            || interval_due(
                tick,
                &mut last_remote_machine_discovery,
                RELAY_DISCOVERY_INTERVAL_TICKS,
            )
        {
            previous_remote_machines_change_sequence = Some(remote_machines_change_sequence);
            let inventory = router.transport_remote_machines_snapshot();
            if previous_remote_machines.as_ref() != Some(&inventory) {
                previous_remote_machines = Some(inventory.clone());
                if !emit_kernel_event(
                    &runtime,
                    &outgoing_tx,
                    &close_tx,
                    &close_requested,
                    KernelEvent::RemoteMachinesChanged {
                        machines: inventory.machines,
                        offline_machines: inventory.offline_machines,
                        directory: inventory.directory,
                    },
                    Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                    None,
                    None,
                )
                .await
                {
                    break;
                }
            }
        }
        if let Some(catalog) = router.transport_provider_catalog_snapshot() {
            if previous_provider_catalog.as_ref() != Some(&catalog) {
                previous_provider_catalog = Some(catalog.clone());
                if !emit_kernel_event(
                    &runtime,
                    &outgoing_tx,
                    &close_tx,
                    &close_requested,
                    KernelEvent::ProviderCatalogChanged {
                        generated_at_ms: crate::session::unix_epoch_ms(),
                        catalog,
                    },
                    Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                    None,
                    None,
                )
                .await
                {
                    break;
                }
            }
        }
        let slices = router.transport_slices_snapshot();
        if previous_slices.as_ref() != Some(&slices) {
            previous_slices = Some(slices.clone());
            if !emit_kernel_event(
                &runtime,
                &outgoing_tx,
                &close_tx,
                &close_requested,
                KernelEvent::SlicesChanged {
                    generated_at_ms: crate::session::unix_epoch_ms(),
                    slices,
                },
                Some(ROOM_LIST_SUBSCRIPTION_SCOPE),
                None,
                None,
            )
            .await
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
                    _ = wait_for_room_list_change(
                        router.wait_for_room_list_change_after(room_list_change_sequence),
                        router.wait_for_session_projection_change_after(
                            session_projection_change_sequence,
                        ),
                    ) => true,
                    // Popups and machine-name / inventory updates are pushed at once.
                    _ = router.wait_for_client_catalog_change_after(client_catalog_sequence) => false,
                    _ = router.wait_for_config_change_after(config_change_sequence) => false,
                    _ = router.wait_for_remote_machines_change_after(remote_machines_change_sequence) => false,
                    _ = passkey_prompts.changed(&router) => false,
                    _ = component_updates.changed() => false,
                }
            },
        )
        .await;
        if matches!(wait_result, Ok(true)) {
            sleep(Duration::from_millis(ROOM_LIST_ROW_COALESCE_MS)).await;
            inventory_dirty = true;
        }
        let elapsed_ticks =
            ((wait_started.elapsed().as_millis() as u64) / WATCH_INTERVAL_MS).max(1);
        tick = tick.wrapping_add(elapsed_ticks);
    }
}

async fn wait_for_room_list_change(
    room_list_change: impl std::future::Future<Output = ()>,
    session_projection_change: impl std::future::Future<Output = ()>,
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
#[tokio::test]
async fn room_list_wait_wakes_for_either_projection_source() {
    tokio::time::timeout(
        Duration::from_secs(1),
        wait_for_room_list_change(std::future::ready(()), std::future::pending::<()>()),
    )
    .await
    .expect("room-list changes should wake inventory projection");

    tokio::time::timeout(
        Duration::from_secs(1),
        wait_for_room_list_change(std::future::pending::<()>(), std::future::ready(())),
    )
    .await
    .expect("session activity projection changes should wake room-list inventory");
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[tokio::test]
async fn row1625_machine_rename_pushes_relay_status_and_remote_machines_without_heartbeat_wait() {
    crate::test_support::isolated_env_test!();
    let machine_name_dir = crate::test_temp_dir::TestTempDir::new("row1625-machine-name");
    std::env::set_var(
        crate::config::machine_name::TEST_FILE_ENV,
        machine_name_dir.path().join("machine-name"),
    );
    let mut config = crate::config::DaemonConfig::for_tests();
    config.machine_name_for_tests = None;
    let app = Arc::new(tokio::sync::Mutex::new(
        crate::app::DaemonApp::bootstrap(config).unwrap(),
    ));
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::clone(&app),
        4,
    ));
    let runtime = Arc::new(KernelTransportRuntime::default());
    let (priority_tx, _priority_rx) = mpsc::channel(64);
    let (event_tx, mut outgoing_rx) = mpsc::channel(64);
    let outgoing_tx = KernelOutgoingSender::new(priority_tx, event_tx);
    let (close_tx, _close_rx) = mpsc::unbounded_channel();
    let close_requested = Arc::new(AtomicBool::new(false));
    let loop_task = tokio::spawn(run_room_list_subscription_loop(
        // Long heartbeat proves the push comes from change notification, not polling.
        Duration::from_secs(60),
        Arc::clone(&router),
        Arc::clone(&runtime),
        outgoing_tx,
        close_tx,
        close_requested,
        crate::local::KernelConnectionClass::Terminal,
    ));

    // Wait for initial RelayStatusChanged before triggering the rename.
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(frame) = outgoing_rx.recv().await {
            if let KernelOutgoingFrame::Event { event, .. } = frame {
                if matches!(*event, KernelEvent::RelayStatusChanged { .. }) {
                    break;
                }
            }
        }
    })
    .await
    .expect("initial RelayStatusChanged should arrive");

    // Rename the machine directly via runtime_state (same path as SetMachineName).
    router
        .runtime_state()
        .set_machine_name(Some("Studio Desk".to_string()))
        .await
        .unwrap();

    let renamed = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(frame) = outgoing_rx.recv().await {
            if let KernelOutgoingFrame::Event { event, .. } = frame {
                if let KernelEvent::RelayStatusChanged { status } = *event {
                    if status.machine_alias.as_deref() == Some("Studio Desk") {
                        return status;
                    }
                }
            }
        }
        panic!("subscription closed before RelayStatusChanged arrived");
    })
    .await
    .expect(
        "machine rename must push RelayStatusChanged immediately without waiting for heartbeat",
    );
    assert_eq!(renamed.machine_alias.as_deref(), Some("Studio Desk"));
    assert!(renamed.machine_name_chosen);

    // Rename a second time in a row; the second name must also push immediately.
    router
        .runtime_state()
        .set_machine_name(Some("Studio Desk 2".to_string()))
        .await
        .unwrap();
    let renamed_twice = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(frame) = outgoing_rx.recv().await {
            if let KernelOutgoingFrame::Event { event, .. } = frame {
                if let KernelEvent::RelayStatusChanged { status } = *event {
                    if status.machine_alias.as_deref() == Some("Studio Desk 2") {
                        return status;
                    }
                }
            }
        }
        panic!("subscription closed before second RelayStatusChanged arrived");
    })
    .await
    .expect("second consecutive rename must also push RelayStatusChanged immediately");
    assert_eq!(
        renamed_twice.machine_alias.as_deref(),
        Some("Studio Desk 2")
    );

    loop_task.abort();
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[tokio::test]
async fn row_2621_store_setting_change_pushes_relay_status_immediately() {
    crate::test_support::isolated_env_test!();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.store.url = None;
    let app = Arc::new(tokio::sync::Mutex::new(
        crate::app::DaemonApp::bootstrap(config).unwrap(),
    ));
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::clone(&app),
        4,
    ));
    let runtime = Arc::new(KernelTransportRuntime::default());
    let (priority_tx, _priority_rx) = mpsc::channel(64);
    let (event_tx, mut outgoing_rx) = mpsc::channel(64);
    let outgoing_tx = KernelOutgoingSender::new(priority_tx, event_tx);
    let (close_tx, _close_rx) = mpsc::unbounded_channel();
    let close_requested = Arc::new(AtomicBool::new(false));
    let loop_task = tokio::spawn(run_room_list_subscription_loop(
        Duration::from_secs(60),
        Arc::clone(&router),
        Arc::clone(&runtime),
        outgoing_tx,
        close_tx,
        close_requested,
        crate::local::KernelConnectionClass::Terminal,
    ));

    // Wait for initial RelayStatusChanged with store_setting = None.
    let initial = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(frame) = outgoing_rx.recv().await {
            if let KernelOutgoingFrame::Event { event, .. } = frame {
                if let KernelEvent::RelayStatusChanged { status } = *event {
                    return status;
                }
            }
        }
        panic!("subscription closed before initial RelayStatusChanged");
    })
    .await
    .expect("initial RelayStatusChanged should arrive");
    assert_eq!(initial.store_setting, None);

    // Turning Store on updates config_projection -> must push RelayStatusChanged within 2s.
    let config_projection = app.lock().await.config_projection_store();
    let mut next_cfg = config_projection.snapshot();
    next_cfg.user_config.store.url = Some("https://store-2621.example.test".into());
    config_projection.update(next_cfg);

    let enabled = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(frame) = outgoing_rx.recv().await {
            if let KernelOutgoingFrame::Event { event, .. } = frame {
                if let KernelEvent::RelayStatusChanged { status } = *event {
                    if status.store_setting.as_deref() == Some("https://store-2621.example.test") {
                        return status;
                    }
                }
            }
        }
        panic!("subscription closed before store enabled RelayStatusChanged");
    })
    .await
    .expect("enabling Store must push RelayStatusChanged immediately without heartbeat");
    assert_eq!(
        enabled.store_setting.as_deref(),
        Some("https://store-2621.example.test")
    );

    // Turning Store off again pushes store_setting = None immediately.
    let mut off_cfg = config_projection.snapshot();
    off_cfg.user_config.store.url = None;
    config_projection.update(off_cfg);

    let disabled = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(frame) = outgoing_rx.recv().await {
            if let KernelOutgoingFrame::Event { event, .. } = frame {
                if let KernelEvent::RelayStatusChanged { status } = *event {
                    if status.store_setting.is_none() {
                        return status;
                    }
                }
            }
        }
        panic!("subscription closed before store disabled RelayStatusChanged");
    })
    .await
    .expect("disabling Store must push RelayStatusChanged immediately without heartbeat");
    assert_eq!(disabled.store_setting, None);

    loop_task.abort();
}
