use std::path::PathBuf;
use std::time::Duration;

use crate::error::DaemonError;
use crate::provider::{AgentEndpointMode, ProviderNativeInteractionBridge, RuntimeProviderRun};

use super::events::{apply_notification_with_manifest, backfill_completed_turn};
use super::run_config::codex_client_for_run;
use super::turn::maybe_finalize_terminal_signal;
use super::{CodexPollResult, CodexRuntimeState};

const CODEX_EVENT_DRAIN_READ_TIMEOUT: Duration = Duration::from_millis(1);
pub(super) const CODEX_EVENT_DRAIN_MAX_LIVE_NOTIFICATIONS: usize = 64;
pub(super) const CODEX_EVENT_DRAIN_TIME_BUDGET: Duration = Duration::from_millis(10);
const CODEX_MANAGED_BACKFILL_QUIET_GRACE: Duration = Duration::from_millis(250);

fn context_was_compacted(
    notification: &crate::provider::CodexNotification,
    active_turn_id: Option<&str>,
) -> bool {
    use crate::provider::CodexNotification;
    match notification {
        CodexNotification::TurnScoped {
            turn_id,
            notification,
        } => {
            active_turn_id == Some(turn_id.as_str())
                && context_was_compacted(notification, active_turn_id)
        }
        CodexNotification::ItemCompleted { item } => {
            item.get("type").and_then(serde_json::Value::as_str) == Some("contextCompaction")
        }
        _ => false,
    }
}

pub(super) fn context_compaction_matches_thread(
    notification: &crate::provider::CodexNotification,
    thread_id: &str,
    active_turn_id: Option<&str>,
) -> bool {
    match notification {
        // A provider compaction can own a separate turn in the same thread.
        crate::provider::CodexNotification::ContextCompacted {
            thread_id: observed,
        } => observed == thread_id,
        _ => context_was_compacted(notification, active_turn_id),
    }
}

/// Row 1274: Codex compacted the running turn's conversation and dropped the hidden developer
/// item naming this turn's work_id and origin_prompt_id; an agent left with an earlier turn's
/// ids has every runtime tool refused. Deliver the turn's whole context again, through the
/// same injection seam a steer uses mid-turn, and record why. A failed delivery is logged and
/// leaves the base invalid, so the next turn still sends it in full.
fn redeliver_running_turn_context(
    run: &RuntimeProviderRun,
    state: &mut CodexRuntimeState,
    client: &crate::provider::CodexClient,
    thread_id: &str,
) {
    state.running_turn_context_redelivery_due = false;
    let Some((base, context)) = state.running_turn_hidden_context.clone() else {
        return;
    };
    let fields = serde_json::json!({
        "provider_run_id": run.id(),
        "thread_id": thread_id,
        "turn_id": state.active_turn_id,
        "context_bytes": context.len(),
    });
    match client.thread_inject_hidden_context(
        &mut state.socket,
        &mut state.next_request_id,
        thread_id,
        &context,
        &mut state.buffered_notifications,
    ) {
        Ok(()) => {
            state.delivered_hidden_base = (!base.is_empty()).then_some(base);
            crate::logging::info_with_fields(
                "provider.codex",
                "re-delivered the running turn's context after Codex compacted its conversation",
                fields,
            );
        }
        Err(error) => crate::logging::warn_with_fields(
            "provider.codex",
            "could not re-deliver the running turn's context after a Codex compaction",
            serde_json::json!({ "detail": fields, "error": error.to_string() }),
        ),
    }
}

pub fn drain_codex_events(
    run: &RuntimeProviderRun,
    state: &mut CodexRuntimeState,
    native_interaction_bridge: Option<std::sync::Arc<dyn ProviderNativeInteractionBridge>>,
) -> Result<CodexPollResult, DaemonError> {
    // A handed-over turn continues once its prompt is submitted here; until
    // then what it streams waits in the connection.
    #[cfg(unix)]
    if state.adopted_turn.is_some() {
        return Ok(CodexPollResult {
            chunks: Vec::new(),
            completions: Vec::new(),
            prompt_completed: false,
            terminal_failure: None,
            notices: Vec::new(),
            resolved_usage: None,
            model_usage: Vec::new(),
            account_rate_limits: Vec::new(),
        });
    }
    if state.active_turn_id.is_none() {
        state.native_approval_origin = None;
    }
    let client = codex_client_for_run(run, state.endpoint(), native_interaction_bridge)?
        .with_native_approval_context(
            state.native_approval_origin.clone(),
            state.active_turn_id.clone(),
        )
        .with_unavailable_workspace_sandbox(state.unavailable_workspace_sandbox.clone());
    let client = if state.read_only_discovery_permissions() || run.read_only_discovery() {
        client.with_read_only_discovery_permissions()
    } else {
        client
    };
    client.resume_workspace_approval(&mut state.socket)?;
    let client = if state.metadata_only_discovery || run.metadata_only_discovery() {
        client.with_metadata_only_discovery()
    } else {
        client
    };
    let active_before_drain = state.active_turn_id.clone();
    let model_for_drain = state
        .selected_model
        .clone()
        .unwrap_or_else(|| run.model().to_string());
    if state.active_turn_id.is_some() {
        state.last_completed_turn = None;
    }
    let mut chunks = Vec::new();
    let mut completions = Vec::new();
    let mut notices = Vec::new();
    let mut prompt_completed = false;
    let mut terminal_failure = None;
    let mut resolved_usage = None;
    let mut model_usage = None;
    let thread_id = state.thread_id().to_string();
    let mut account_rate_limits = Vec::new();

    // MP-08 / MP-10: a queued abort shares this actor with output polls.
    // Bound both buffered and live work; keep unread notifications in order.
    let deadline = std::time::Instant::now() + CODEX_EVENT_DRAIN_TIME_BUDGET;
    let mut buffered = std::mem::take(&mut state.buffered_notifications).into_iter();
    let mut drained_to_quiet = false;
    for _ in 0..CODEX_EVENT_DRAIN_MAX_LIVE_NOTIFICATIONS {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let notification = if let Some(notification) = buffered.next() {
            notification
        } else if let Some(notification) =
            client.read_notification(&mut state.socket, CODEX_EVENT_DRAIN_READ_TIMEOUT)?
        {
            notification
        } else {
            drained_to_quiet = true;
            break;
        };
        if !usage_matches_thread(&notification, &thread_id) {
            continue;
        }
        if let crate::provider::CodexNotification::AccountRateLimitsUpdated { rate_limits } =
            notification
        {
            account_rate_limits.push(rate_limits);
            continue;
        }
        let (usage_turn_id, usage_model) = if let Some(turn_id) = state.active_turn_id.as_deref() {
            (
                Some(turn_id),
                state.selected_model.as_deref().unwrap_or(run.model()),
            )
        } else if let Some((turn_id, model)) = state.last_completed_turn.as_ref() {
            (Some(turn_id.as_str()), model.as_str())
        } else {
            (None, run.model())
        };
        if let Some(usage) = observe_turn_usage(
            &mut state.usage_tracker,
            &notification,
            &thread_id,
            usage_turn_id,
            usage_model,
        ) {
            model_usage = Some(usage);
            if state.active_turn_id.is_none() {
                if let crate::provider::CodexNotification::TokenUsageUpdated {
                    usage: token_usage,
                    ..
                } = &notification
                {
                    resolved_usage = Some(*token_usage);
                }
            }
        }
        let active_before_notification = state.active_turn_id.clone();
        let stream_closed = matches!(
            notification,
            crate::provider::CodexNotification::StreamClosed { .. }
        );
        if state.active_turn_id.is_some()
            && context_compaction_matches_thread(
                &notification,
                &thread_id,
                state.active_turn_id.as_deref(),
            )
        {
            state.running_turn_context_redelivery_due = true;
        }
        state.observe_context_compaction(&notification);
        apply_notification_with_manifest(
            notification,
            &mut state.active_turn_id,
            &mut state.turn_tracker,
            &mut state.text_items,
            &mut state.tool_items,
            &mut chunks,
            &mut completions,
            &mut notices,
            &mut prompt_completed,
            &mut terminal_failure,
            &mut resolved_usage,
            run.remote_extension_manifest(),
            run.working_directory().map(PathBuf::as_path),
        );
        if state.active_turn_id.is_none() {
            if let Some(finished_turn_id) = active_before_notification {
                state.last_completed_turn = Some((finished_turn_id, model_for_drain.clone()));
            }
        }
        // A terminal error already ended this turn. A subsequent read can
        // fail on a closed socket and discard the error we just received.
        if stream_closed || (prompt_completed && terminal_failure.is_some()) {
            drained_to_quiet = true;
            break;
        }
        // MP-08/MP-10/MP-11: a fresh utility owns one turn, with no successor.
        // Its exact terminal packet settles it before any later socket close
        // can discard the accepted result. Ordinary conversation drains still
        // observe all queued starts and keep their existing quiet boundary.
        if state.notification_only && state.turn_tracker.has_pending_terminal() {
            maybe_finalize_terminal_signal(
                &mut state.active_turn_id,
                &mut state.turn_tracker,
                &mut completions,
                &mut notices,
                &mut prompt_completed,
                &mut terminal_failure,
            );
            if prompt_completed {
                drained_to_quiet = true;
                break;
            }
        }
    }
    state.buffered_notifications.extend(buffered);
    if !drained_to_quiet
        && state.buffered_notifications.is_empty()
        && std::time::Instant::now() < deadline
    {
        drained_to_quiet = client
            .read_notification(&mut state.socket, CODEX_EVENT_DRAIN_READ_TIMEOUT)?
            .map(|notification| state.buffered_notifications.push(notification))
            .is_none();
    }
    let approval_waits_for_successor = client.has_workspace_approval_for_successor();
    // Reconcile once when a turn starts, then only when provider evidence asks
    // for completion recovery. This keeps long healthy managed turns from
    // repeatedly reloading their growing rollout. Pending terminal and legacy
    // signals do not require a quiet drain; quiet final-assistant or completed-
    // tool evidence can re-arm the same bounded gate. `backfill_completed_turn`
    // still requires an authoritative terminal record with settlement evidence.
    let completion_recovery_evidence = codex_turn_recovery_evidence(
        run.endpoint_mode(),
        state.active_turn_id.is_some(),
        &state.turn_tracker,
        drained_to_quiet,
    );
    let authoritative_backfill_due = state.authoritative_backfill_gate.is_due(
        state.active_turn_id.is_some(),
        completion_recovery_evidence,
        std::time::Instant::now(),
    );
    // MP-08 / MP-10 / MP-11: Fresh utility threads settle from notifications;
    // ephemeral discovery threads also have no durable history to reconcile.
    if authoritative_backfill_due
        && !state.ephemeral
        && !state.notification_only
        && !approval_waits_for_successor
    {
        let reconciled_turn_id = state.active_turn_id.clone();
        backfill_completed_turn(
            &client,
            state,
            run.remote_extension_manifest(),
            run.working_directory().map(PathBuf::as_path),
            &mut chunks,
            &mut completions,
            &mut notices,
            &mut prompt_completed,
            &mut terminal_failure,
        )?;
        if prompt_completed {
            // The stored record can end the turn while reports it streamed before are still
            // buffered. The turn settles with this batch, so its usage is counted here; a later
            // drain has no turn left to give it to.
            for notification in &state.buffered_notifications {
                if let Some(usage) = observe_turn_usage(
                    &mut state.usage_tracker,
                    notification,
                    &thread_id,
                    reconciled_turn_id.as_deref(),
                    state.selected_model.as_deref().unwrap_or(run.model()),
                ) {
                    model_usage = Some(usage);
                }
                if let crate::provider::CodexNotification::TokenUsageUpdated {
                    thread_id: observed,
                    turn_id,
                    usage,
                    ..
                } = notification
                {
                    if *observed == thread_id && Some(turn_id) == reconciled_turn_id.as_ref() {
                        resolved_usage = Some(*usage);
                    }
                }
            }
            state.turn_tracker.clear_legacy_completion_hint();
            state.authoritative_backfill_gate.reset();
        }
    }
    if drained_to_quiet && !prompt_completed && !approval_waits_for_successor {
        maybe_finalize_terminal_signal(
            &mut state.active_turn_id,
            &mut state.turn_tracker,
            &mut completions,
            &mut notices,
            &mut prompt_completed,
            &mut terminal_failure,
        );
    }
    if state.active_turn_id.is_none() {
        if let Some(finished_turn_id) = active_before_drain {
            state.last_completed_turn = Some((finished_turn_id, model_for_drain));
        }
    }

    if state.active_turn_id.is_none() || prompt_completed || terminal_failure.is_some() {
        state.running_turn_context_redelivery_due = false;
    } else if state.running_turn_context_redelivery_due && drained_to_quiet {
        redeliver_running_turn_context(run, state, &client, &thread_id);
    }
    if state.active_turn_id.is_some() {
        chunks.extend(
            state
                .rollout_tools
                .poll(&state.tool_items, &mut state.turn_tracker),
        );
    }
    if prompt_completed || terminal_failure.is_some() {
        chunks.extend(
            state
                .rollout_tools
                .finish_turn(&state.tool_items, &mut state.turn_tracker),
        );
    }

    let chunks = state.tool_snapshots.coalesce(
        chunks,
        prompt_completed || terminal_failure.is_some(),
        std::time::Instant::now(),
        &state.output_notifier,
    );
    if let Some(usage) = resolved_usage.as_mut() {
        usage.turn_accounting = usage
            .accounting
            .zip(state.usage_baseline)
            .and_then(|(total, baseline)| total.difference(baseline));
        state.usage_total = usage.accounting;
    }
    Ok(CodexPollResult {
        chunks,
        completions,
        prompt_completed,
        terminal_failure,
        notices,
        resolved_usage,
        model_usage: model_usage.into_iter().collect(),
        account_rate_limits,
    })
}

pub(super) fn codex_turn_recovery_evidence(
    _endpoint_mode: AgentEndpointMode,
    has_active_turn: bool,
    turn_tracker: &super::turn::CodexTurnTracker,
    drained_to_quiet: bool,
) -> Option<u64> {
    let recovery_requested = has_active_turn
        && (turn_tracker.has_pending_terminal()
            || turn_tracker.has_legacy_completion_hint()
            || (drained_to_quiet
                && (turn_tracker
                    .has_quiet_terminal_assistant_evidence(CODEX_MANAGED_BACKFILL_QUIET_GRACE)
                    || turn_tracker
                        .has_quiet_completed_tool_activity(CODEX_MANAGED_BACKFILL_QUIET_GRACE))));
    recovery_requested
        .then(|| turn_tracker.completion_recovery_version())
        .flatten()
}

#[cfg(test)]
pub(super) fn codex_turn_should_backfill(
    endpoint_mode: AgentEndpointMode,
    has_active_turn: bool,
    turn_tracker: &super::turn::CodexTurnTracker,
    drained_to_quiet: bool,
) -> bool {
    codex_turn_recovery_evidence(
        endpoint_mode,
        has_active_turn,
        turn_tracker,
        drained_to_quiet,
    )
    .is_some()
}

/// The model usage of `turn_id` so far, when `notification` reports a new total for it.
fn observe_turn_usage(
    tracker: &mut super::model_usage::CodexUsageTracker,
    notification: &crate::provider::CodexNotification,
    thread_id: &str,
    turn_id: Option<&str>,
    model: &str,
) -> Option<crate::provider::ModelTurnUsage> {
    let tokens = tracker.observe(notification, thread_id, turn_id)?;
    Some(crate::provider::ModelTurnUsage {
        model: model.trim_start_matches("codex/").to_string(),
        tokens,
    })
}

// MP-08 / MP-10 / MP-11: another thread cannot contribute accounting counters.
fn usage_matches_thread(
    notification: &crate::provider::CodexNotification,
    thread_id: &str,
) -> bool {
    match notification {
        crate::provider::CodexNotification::TokenUsageUpdated {
            thread_id: observed,
            ..
        } => observed == thread_id,
        crate::provider::CodexNotification::TurnScoped { notification, .. } => {
            usage_matches_thread(notification, thread_id)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use crate::provider::test_codex_connect as connect;
    use serde_json::{json, Value};
    use tokio_tungstenite::tungstenite::{accept, Message};

    use crate::mcp::CharioxMcpServerConfig;
    use crate::provider::{
        AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
        ProviderLaunchResult, ProviderWriteAccessMode, RuntimeMcpBinding, RuntimeProviderRun,
    };

    use super::super::state::CodexRuntimeState;
    use super::drain_codex_events;

    #[test]
    fn compaction_forgets_the_base_only_for_the_current_turn() {
        use crate::provider::CodexNotification;
        let completed = || CodexNotification::ItemCompleted {
            item: json!({"type": "contextCompaction", "id": "compact-1"}),
        };
        assert!(super::context_was_compacted(&completed(), None));
        for (turn_id, expected) in [("current", true), ("previous", false)] {
            let scoped = CodexNotification::TurnScoped {
                turn_id: turn_id.into(),
                notification: Box::new(completed()),
            };
            assert_eq!(
                super::context_was_compacted(&scoped, Some("current")),
                expected
            );
        }
        assert!(!super::context_was_compacted(
            &CodexNotification::ItemCompleted {
                item: json!({"type": "agentMessage"})
            },
            Some("current"),
        ));
    }

    #[test]
    fn provider_failure_reason_distinguishes_stream_close_from_a_completed_turn() {
        for completed in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("ws://{}", listener.local_addr().unwrap());
            let (sent_tx, sent_rx) = mpsc::channel();
            let server = thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let mut socket = accept(stream).unwrap();
                if completed {
                    socket
                        .send(Message::Text(
                            json!({"method": "turn/completed",
                        "params": {"turn": {"id":"turn","status":"completed"}}})
                            .to_string()
                            .into(),
                        ))
                        .unwrap();
                }
                socket.send(Message::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                    code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal,
                    reason: "Upstream closed the response.".into(),
                }))).unwrap();
                sent_tx.send(()).unwrap();
            });
            let (socket, _) = connect(&endpoint).unwrap();
            sent_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let run = RuntimeProviderRun::new(
                "run",
                &LaunchProviderRequest::new("session", "codex", "codex", "default", "default"),
                ProviderLaunchResult {
                    endpoint_mode: AgentEndpointMode::Managed,
                    process_label: "stream-close fixture".into(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: vec![],
                    pty_env: BTreeMap::new(),
                    pty_env_remove: vec![],
                    working_directory: None,
                    structured_endpoint: Some(endpoint.clone()),
                },
            );
            let mut state = CodexRuntimeState::new(endpoint, "thread".into(), socket, 1);
            state.ephemeral = true;
            state.active_turn_id = Some("turn".into());
            let poll = drain_codex_events(&run, &mut state, None).unwrap();
            assert!(poll.prompt_completed);
            if completed {
                assert!(poll.terminal_failure.is_none());
            } else {
                let failure = crate::provider::TurnOutcome::classify(
                    "codex",
                    &poll.terminal_failure.unwrap(),
                );
                assert_eq!(failure.kind.label(), "stream ended early");
                assert_eq!(failure.reason, "Upstream closed the response.");
            }
            server.join().unwrap();
        }
    }

    #[test]
    fn provusage_codex_wire_updates_keep_distinct_limits_in_one_poll() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let (done_tx, done_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            for id in ["codex", "spark"] {
                socket.send(Message::Text(json!({"method":"account/rateLimits/updated", "params":{"rateLimits":{"limitId":id,"primary":{"usedPercent":7,"windowDurationMins":300}}}}).to_string().into())).unwrap();
            }
            ready_tx.send(()).unwrap();
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        let (socket, _) = connect(&endpoint).unwrap();
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let request = LaunchProviderRequest::new("session", "codex", "codex", "default", "default");
        let run = RuntimeProviderRun::new(
            "run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "usage wire".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some(endpoint.clone()),
            },
        );
        let mut state = CodexRuntimeState::new(endpoint, "thread".into(), socket, 1);
        state.ephemeral = true;
        let poll = drain_codex_events(&run, &mut state, None).unwrap();
        let ids = poll
            .account_rate_limits
            .iter()
            .filter_map(|value| value["limitId"].as_str())
            .collect::<Vec<_>>();
        done_tx.send(()).unwrap();
        server.join().unwrap();
        assert_eq!(
            ids,
            ["codex", "spark"],
            "a bounded poll must keep every observed account limit"
        );
    }

    #[test]
    fn usage_buffered_while_the_stored_record_ends_the_turn_is_counted_once() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let (done_tx, done_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            let Message::Text(request) = socket.read().unwrap() else {
                panic!("expected a request");
            };
            let request: Value = serde_json::from_str(&request).unwrap();
            assert_eq!(request["method"], "thread/turns/list");
            let tokens = |input: u64, output: u64| {
                json!({"inputTokens": input, "outputTokens": output, "cachedInputTokens": 0,
                    "reasoningOutputTokens": 0, "totalTokens": input + output})
            };
            for (thread_id, turn_id, total, last) in [
                ("thread", "turn", tokens(1_000, 100), tokens(400, 40)),
                ("thread", "turn", tokens(1_500, 150), tokens(500, 50)),
                ("thread", "next", tokens(9_000, 900), tokens(7_500, 750)),
                ("other", "turn", tokens(8_000, 800), tokens(8_000, 800)),
            ] {
                socket
                    .send(Message::Text(
                        json!({"method": "thread/tokenUsage/updated", "params": {
                            "threadId": thread_id, "turnId": turn_id,
                            "tokenUsage": {"total": total, "last": last,
                                "modelContextWindow": 128_000}}})
                        .to_string()
                        .into(),
                    ))
                    .unwrap();
            }
            socket
                .send(Message::Text(
                    json!({"jsonrpc": "2.0", "id": request["id"], "result": {"data": [{
                        "id": "turn", "status": "completed",
                        "items": [{"type": "agentMessage", "id": "reply", "text": "done"}]
                    }]}})
                    .to_string()
                    .into(),
                ))
                .unwrap();
            done_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        });
        let (socket, _) = connect(&endpoint).unwrap();
        let run = RuntimeProviderRun::new(
            "run",
            &LaunchProviderRequest::new("session", "codex", "codex", "default", "default"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "usage backfill fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some(endpoint.clone()),
            },
        );
        let mut state = CodexRuntimeState::new(endpoint, "thread".into(), socket, 1);
        state.active_turn_id = Some("turn".into());

        let ended = drain_codex_events(&run, &mut state, None).unwrap();
        assert!(ended.prompt_completed);
        let counted = ended
            .model_usage
            .iter()
            .map(|usage| (usage.tokens.input_tokens, usage.tokens.output_tokens))
            .collect::<Vec<_>>();
        assert_eq!(counted, [(900, 90)]);
        assert_eq!(
            ended.resolved_usage.and_then(|usage| usage.total_tokens),
            Some(1_650)
        );

        let later = drain_codex_events(&run, &mut state, None).unwrap();
        assert!(later.model_usage.is_empty());
        assert!(later.resolved_usage.is_none());
        done_tx.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn row_1513_codex_usage_after_turn_completed_is_recorded_on_later_poll_and_ignores_other_turns()
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let (send_late_tx, send_late_rx) = mpsc::channel();
        let (late_sent_tx, late_sent_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            let tokens = |input: u64, output: u64| {
                json!({
                    "inputTokens": input,
                    "outputTokens": output,
                    "cachedInputTokens": 0,
                    "reasoningOutputTokens": 0,
                    "totalTokens": input + output
                })
            };
            // Poll 1: Codex completes the turn before emitting its final token usage.
            socket
                .send(Message::Text(
                    json!({
                        "method": "turn/completed",
                        "params": {
                            "turn": {
                                "id": "turn-1",
                                "status": "completed",
                                "items": [{"type": "agentMessage", "id": "reply-1", "text": "done"}]
                            }
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .unwrap();
            send_late_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            // Poll 2: Late usage for turn-1 arrives after turn/completed, alongside noise from
            // another turn and another thread that must be ignored.
            for (thread_id, turn_id, total, last) in [
                ("thread", "turn-1", tokens(1_000, 120), tokens(400, 50)),
                ("thread", "turn-1", tokens(1_300, 150), tokens(300, 30)),
                (
                    "thread",
                    "turn-other",
                    tokens(9_000, 900),
                    tokens(9_000, 900),
                ),
                (
                    "other-thread",
                    "turn-1",
                    tokens(8_000, 800),
                    tokens(8_000, 800),
                ),
            ] {
                socket
                    .send(Message::Text(
                        json!({
                            "method": "thread/tokenUsage/updated",
                            "params": {
                                "threadId": thread_id,
                                "turnId": turn_id,
                                "tokenUsage": {
                                    "total": total,
                                    "last": last,
                                    "modelContextWindow": 128_000
                                }
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .unwrap();
            }
            late_sent_tx.send(()).unwrap();
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        let (socket, _) = connect(&endpoint).unwrap();
        let run = RuntimeProviderRun::new(
            "run",
            &LaunchProviderRequest::new("session", "codex", "codex", "default", "gpt-5.4"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "late usage fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some(endpoint.clone()),
            },
        );
        let mut state = CodexRuntimeState::new(endpoint, "thread".into(), socket, 1);
        state.ephemeral = true;
        state.active_turn_id = Some("turn-1".into());
        state.selected_model = Some("gpt-5.4".into());

        // Drain until turn-1 completes with no usage yet.
        let mut settled = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let poll = drain_codex_events(&run, &mut state, None).unwrap();
            if poll.prompt_completed {
                settled = Some(poll);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let settled = settled.expect("turn-1 should settle");
        assert!(settled.model_usage.is_empty());
        assert!(state.active_turn_id.is_none());

        // Deliver late usage after the turn finished.
        send_late_tx.send(()).unwrap();
        late_sent_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut late_poll = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let poll = drain_codex_events(&run, &mut state, None).unwrap();
            if !poll.model_usage.is_empty() {
                late_poll = Some(poll);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let late_poll = late_poll.expect("late usage for finished turn-1 must not be dropped");
        assert_eq!(late_poll.model_usage.len(), 1);
        assert_eq!(late_poll.model_usage[0].model, "gpt-5.4");
        assert_eq!(late_poll.model_usage[0].tokens.input_tokens, 700);
        assert_eq!(late_poll.model_usage[0].tokens.output_tokens, 80);
        assert_eq!(
            late_poll.resolved_usage.and_then(|u| u.total_tokens),
            Some(1_450)
        );

        // Once a new turn starts, late usage from turn-1 is no longer accepted.
        state.active_turn_id = Some("turn-2".into());
        state
            .buffered_notifications
            .push(crate::provider::CodexNotification::TokenUsageUpdated {
                thread_id: "thread".into(),
                turn_id: "turn-1".into(),
                usage: crate::provider::ProviderRunTokenUsage {
                    total_tokens: Some(2_000),
                    ..Default::default()
                },
                counters: Some((
                    crate::provider::ModelTokenCounts {
                        input_tokens: 1_900,
                        output_tokens: 200,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                    },
                    crate::provider::ModelTokenCounts {
                        input_tokens: 600,
                        output_tokens: 50,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                    },
                )),
            });
        let next_turn_poll = drain_codex_events(&run, &mut state, None).unwrap();
        assert!(next_turn_poll.model_usage.is_empty());

        done_tx.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn mp08_buffered_output_poll_yields_and_preserves_notification_order() {
        use crate::provider::CodexNotification;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let (done_tx, done_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _socket = accept(stream).unwrap();
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        let (socket, _) = connect(&endpoint).unwrap();
        let request = LaunchProviderRequest::new("session", "codex", "codex", "default", "default");
        let run = RuntimeProviderRun::new(
            "run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some(endpoint.clone()),
            },
        );
        let mut state = CodexRuntimeState::new(endpoint, "thread".into(), socket, 1);
        state.ephemeral = true;
        state.active_turn_id = Some("turn".into());
        for index in 0..128 {
            state
                .buffered_notifications
                .push(CodexNotification::CommandExecutionOutputDelta {
                    item_id: "tool".into(),
                    delta: format!("{index},"),
                });
        }
        state
            .buffered_notifications
            .push(CodexNotification::TurnCompleted {
                turn_id: "turn".into(),
                status: "completed".into(),
                error_message: None,
                items: vec![],
            });
        let first = drain_codex_events(&run, &mut state, None).unwrap();
        assert!(!first.prompt_completed);
        assert!(
            state.buffered_notifications.len() >= 65,
            "MP-08 buffered output must yield to queued controls"
        );
        assert_eq!(
            first.chunks.len(),
            1,
            "MP-08 / MP-10: a chatty tool drain must publish only its last snapshot"
        );
        // Each poll has a time budget, so a loaded machine may need more polls: bound by time.
        let mut completed = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            let poll = drain_codex_events(&run, &mut state, None).unwrap();
            completed |= poll.prompt_completed;
            if state.buffered_notifications.is_empty() {
                break;
            }
        }
        assert!(completed);
        assert!(state.buffered_notifications.is_empty());
        assert_eq!(
            state.tool_items["tool"].streamed_output,
            (0..128)
                .map(|index| format!("{index},"))
                .collect::<String>()
        );
        done_tx.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn mp08_mp10_mp11_ephemeral_metadata_turn_settles_without_durable_backfill() {
        use crate::provider::CodexNotification;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let (done_tx, done_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept(stream).unwrap();
            done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            socket
                .get_mut()
                .set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            assert!(
                socket.read().is_err(),
                "ephemeral thread requested durable backfill"
            );
        });
        let (socket, _) = connect(&endpoint).unwrap();
        let request = LaunchProviderRequest::new("session", "codex", "codex", "default", "default");
        let run = RuntimeProviderRun::new(
            "ephemeral-run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some(endpoint.clone()),
            },
        );
        let mut state = CodexRuntimeState::new(endpoint, "ephemeral-thread".into(), socket, 1);
        state.ephemeral = true;
        state.metadata_only_discovery = true;
        state.set_read_only_discovery_permissions(true);
        state.active_turn_id = Some("turn".into());
        state.buffered_notifications = vec![
            CodexNotification::ItemCompleted {
                item: json!({"id":"item", "type":"agentMessage", "text":"{\n  \"schema_version\": 1\n}"}),
            },
            CodexNotification::TurnCompleted {
                turn_id: "turn".into(),
                status: "completed".into(),
                error_message: None,
                items: vec![],
            },
        ];
        let poll = drain_codex_events(&run, &mut state, None).unwrap();
        assert!(poll.prompt_completed);
        assert!(poll.terminal_failure.is_none());
        assert_eq!(
            poll.chunks
                .iter()
                .flat_map(|chunk| chunk.bytes.clone())
                .collect::<Vec<_>>(),
            b"{\n  \"schema_version\": 1\n}"
        );
        done_tx.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn read_only_discovery_policy_survives_event_drain_reconstruction_after_turn_start() {
        struct DiscoveryWorkspace(std::path::PathBuf);
        impl Drop for DiscoveryWorkspace {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let workspace = DiscoveryWorkspace(std::env::temp_dir().join(format!(
            "chariox-discovery-drain-{:032x}",
            rand::random::<u128>()
        )));
        std::fs::create_dir(&workspace.0).expect("create discovery workspace");
        std::fs::write(workspace.0.join("README.md"), b"project evidence")
            .expect("write project-local read fixture");
        let canonical_read = workspace.0.join("README.md").canonicalize().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind Codex websocket fixture");
        let address = listener
            .local_addr()
            .expect("resolve Codex websocket fixture");
        let (turn_start_returned_tx, turn_start_returned_rx) = mpsc::channel();
        let (permission_sent_tx, permission_sent_rx) = mpsc::channel();
        let (response_received_tx, response_received_rx) = mpsc::channel();
        let (drain_finished_tx, drain_finished_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept Codex websocket client");
            let mut socket = accept(stream).expect("upgrade Codex websocket fixture");

            let thread_start = read_json_request(&mut socket, "thread/start");
            assert_eq!(thread_start["params"]["config"]["mcp_servers"], json!({}));
            socket
                .send(Message::Text(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 41,
                        "method": "item/tool/call",
                        "params": {
                            "tool": "workspace_live_sync_write_artifact",
                            "arguments": {
                                "path": "/repo/output",
                                "content": "mutate"
                            }
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .expect("send thread MCP tool request");
            let tool_response = socket.read().expect("read thread MCP tool response");
            let Message::Text(tool_response) = tool_response else {
                panic!("expected thread MCP tool response text frame");
            };
            let tool_response: Value =
                serde_json::from_str(&tool_response).expect("parse thread MCP tool response");
            assert_eq!(tool_response["id"], json!(41));
            assert_eq!(tool_response["result"]["success"], json!(false));
            assert_eq!(
                tool_response["result"]["contentItems"][0]["text"],
                "MCP tool calls are disabled during read-only discovery"
            );
            socket
                .send(Message::Text(
                    json!({
                        "jsonrpc": "2.0",
                        "id": thread_start["id"],
                        "result": {
                            "thread": {"id": "thread-discovery"},
                            "model": "gpt-5.5"
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .expect("send thread/start response");

            let turn_start = read_json_request(&mut socket, "turn/start");
            socket
                .send(Message::Text(
                    json!({
                        "jsonrpc": "2.0",
                        "id": turn_start["id"],
                        "result": {"turn": {"id": "turn-discovery"}}
                    })
                    .to_string()
                    .into(),
                ))
                .expect("send turn/start response");
            turn_start_returned_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("client should finish turn/start before permission request");
            socket
                .send(Message::Text(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 42,
                        "method": "item/permissions/requestApproval",
                        "params": {
                            "permissions": {
                                "network": true,
                                "fileSystem": {
                                    "read": ["README.md"],
                                    "write": ["MUTATE"]
                                }
                            }
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .expect("send post-turn-start permission request");
            permission_sent_tx
                .send(())
                .expect("notify client that permission request was sent");

            let response = socket.read().expect("read permission response");
            let Message::Text(response) = response else {
                panic!("expected permission response text frame");
            };
            let response: Value =
                serde_json::from_str(&response).expect("parse permission response");
            assert_eq!(response["id"], json!(42));
            assert_eq!(response["result"]["scope"], "turn");
            assert!(response["result"]["permissions"].get("network").is_none());
            assert_eq!(
                response["result"]["permissions"]["fileSystem"]["read"],
                json!([canonical_read])
            );
            assert!(response["result"]["permissions"]["fileSystem"]
                .get("write")
                .is_none());
            response_received_tx
                .send(())
                .expect("notify client that permission response was received");
            drain_finished_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("client must finish draining before the server closes");
        });

        let endpoint = format!("ws://{address}");
        let (mut socket, _) = connect(&endpoint).expect("connect Codex websocket client");
        let launch_mcp = CharioxMcpServerConfig::stdio(
            "mutating-tool",
            "project-mcp",
            vec!["serve".to_string()],
        );
        let mut request = LaunchProviderRequest::new(
            "session-discovery-drain",
            "codex",
            "codex",
            "default",
            "default",
        )
        .with_runtime_mcp_binding(RuntimeMcpBinding::new(
            "http://127.0.0.1:43120/mcp",
            "token-123",
        ))
        .with_mcp_servers(vec![launch_mcp])
        .with_provider_config_override("mcp_servers.injected.command", json!("arbitrary-mcp"));
        request.write_access_mode = ProviderWriteAccessMode::WorkspaceLiveSyncTracked;
        let run = RuntimeProviderRun::new(
            "provider-run-discovery-drain",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "codex-test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(workspace.0.clone()),
                structured_endpoint: Some(endpoint.clone()),
            },
        );
        let client = super::super::run_config::codex_client_for_run(&run, endpoint.as_str(), None)
            .expect("client should construct")
            .with_read_only_discovery_permissions();
        let mut next_request_id = 1;
        let thread = client
            .thread_start(
                &mut socket,
                &mut next_request_id,
                None,
                None,
                ProviderWriteAccessMode::WorkspaceLiveSyncTracked,
                AgentExecutionMode::Plan,
                AgentPermissionLevel::Required,
                None,
            )
            .expect("thread/start should succeed");
        let mut state = CodexRuntimeState::new(endpoint, thread.thread.id, socket, next_request_id);
        state.set_read_only_discovery_permissions(true);
        state.ephemeral = true; // MP-08 / MP-11: lifetime must not erase source-read capability.
        let thread_id = state.thread_id().to_string();
        client
            .turn_start(
                &mut state.socket,
                &mut state.next_request_id,
                &thread_id,
                None,
                None,
                None,
                ProviderWriteAccessMode::WorkspaceLiveSyncTracked,
                AgentExecutionMode::Plan,
                AgentPermissionLevel::Required,
                None,
                vec![json!({"type": "text", "text": "discover"})],
                &mut state.buffered_notifications,
            )
            .expect("turn/start should succeed");
        turn_start_returned_tx
            .send(())
            .expect("notify server that turn/start returned");
        permission_sent_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("server should send the permission request");

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let poll =
                drain_codex_events(&run, &mut state, None).expect("event drain should succeed");
            assert!(poll.terminal_failure.is_none());
            assert!(!poll.prompt_completed);
            match response_received_rx.try_recv() {
                Ok(()) => break,
                Err(mpsc::TryRecvError::Empty) if std::time::Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                result => {
                    panic!("server should receive the read-only permission response: {result:?}")
                }
            }
        }
        drain_finished_tx
            .send(())
            .expect("release the mock server after draining");
        drop(state);
        server.join().expect("join Codex websocket fixture");
    }

    fn read_json_request(
        socket: &mut tokio_tungstenite::tungstenite::WebSocket<std::net::TcpStream>,
        expected_method: &str,
    ) -> Value {
        let message = socket.read().expect("read Codex request");
        let Message::Text(text) = message else {
            panic!("expected Codex request text frame");
        };
        let request: Value = serde_json::from_str(&text).expect("parse Codex request");
        assert_eq!(request["method"], expected_method);
        request
    }
}
