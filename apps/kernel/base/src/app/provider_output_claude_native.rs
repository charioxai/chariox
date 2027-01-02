use std::fs;
use std::path::PathBuf;

use serde_json::Value;

use super::provider_output_fanout::ProviderOutputFanout;
use crate::app::DaemonApp;
use crate::app::KernelPromptDispatch;
use crate::error::DaemonError;
use crate::provider::{
    ContextCompaction, ProviderNativeInteractionBridge, ProviderPromptSignalBatch,
    ProviderResumeState, RuntimeProviderRun,
};
use crate::session::{
    unix_epoch_ms, PromptAttachment, RuntimeInteraction, RuntimeInteractionChoice,
    RuntimeInteractionChoiceStyle, RuntimeInteractionKind, RuntimeInteractionLevel,
};
use crate::terminal::TerminalOutputKind;

pub mod attachments;
mod awaiting_rows;
mod cancel_fence;
pub mod context_delivery;
pub(crate) mod hidden_context;
pub mod live_reply;
mod local_denial;
pub mod permission;
mod question;
pub mod reader_state;
mod readiness;
mod session_start;
mod start_screen;
mod startup_exit;
#[cfg(any(test, feature = "test-support"))]
pub mod startup_test_helpers;
pub mod transcript;
mod trust_dialog;
mod typed_prompt;
mod workspace_trust;

pub use cancel_fence::fence_cancelled_claude_turn;
pub use context_delivery::clear_claude_context_delivery_for_settled_prompt;
pub use permission::write_claude_hook_context_response;
pub use permission::{claude_permission_title, format_claude_permission_message};
#[cfg(any(test, feature = "test-support"))]
pub use permission::{write_claude_hook_context_rejection, write_claude_permission_payload};
pub use start_screen::{
    claude_headless_owner_decision_pending, claude_headless_prompt_written,
    claude_headless_stuck_screen_line,
};
pub use startup_exit::claude_native_startup_exit;
pub use trust_dialog::{
    claude_native_trust_dialog_update, claude_native_trust_interaction_id,
    claude_native_trust_keys, ClaudeTrustDialog, ClaudeTrustKeys,
};

use attachments::{
    extract_claude_native_prompt_attachments, format_claude_native_attachment_prompt_suffix,
    join_claude_context,
};
use cancel_fence::{
    claude_stopped_turn, claude_turn_fenced, release_claude_cancelled_turn, StoppedTurn,
};
use live_reply::Adoption;
use permission::{
    append_claude_headless_debug, claude_headless_bypass_confirmation_visible,
    claude_headless_bypass_selection_pending, claude_headless_composer_visible,
    claude_headless_prompt_waiting_in_composer, claude_headless_workspace_trust_denied,
    claude_headless_workspace_trust_interaction_id,
    claude_headless_workspace_trust_interaction_marker, claude_headless_workspace_trust_timed_out,
    claude_headless_workspace_trust_visible, claude_native_marker, claude_permission_recent_file,
    claude_rendered_permission_details, claude_rendered_permission_visible,
    claude_workspace_trust_approval_input, claude_workspace_trust_selection_started_at,
    claude_yolo_rendered_permission_confirmation_pending, clear_claude_hook_permission_tombstone,
    clear_claude_permission_recent, clear_claude_yolo_rendered_permission_confirmation,
    extract_native_hidden_instructions, mark_claude_headless_prompt_queued,
    mark_claude_workspace_trust_timed_out, mark_claude_yolo_rendered_permission_confirmed,
    normalize_claude_visible_prompt_for_headless, read_claude_headless_submit_retry,
    redact_native_hidden_instructions, should_bridge_claude_permission,
    take_claude_permission_inputs, take_claude_workspace_trust_timed_out,
    take_matching_claude_hook_permission_tombstone, timestamp_millis,
    update_claude_permission_recent, write_claude_headless_bypass_selection_marker,
    write_claude_headless_startup_wait_marker, write_claude_headless_submit_retry,
    write_claude_headless_workspace_trust_denied_marker,
    write_claude_headless_workspace_trust_interaction_marker,
    write_claude_headless_workspace_trust_timed_out_marker, write_claude_hook_permission_tombstone,
    write_claude_native_marker, write_claude_permission_input, write_claude_permission_interrupt,
    write_claude_permission_passthrough, write_claude_permission_response,
    write_claude_question_answers, write_claude_workspace_trust_selection_marker,
};
use question::{
    ask_claude_question, claude_question_updated_input, claude_questions, QuestionOutcome,
};
use readiness::{
    CLAUDE_HEADLESS_RETRY_MS, CLAUDE_INITIAL_COMPOSER_WAIT_MS, CLAUDE_STARTUP_SETTLE_MS,
};
use transcript::{
    drain_claude_transcript_raw_since, known_claude_transcript_paths,
    load_claude_transcript_cursor, remember_claude_transcript_path, save_claude_transcript_cursor,
};

const CLAUDE_TRANSCRIPT_STOP_DRAIN_MS: u64 = 300;
pub const CLAUDE_TRANSCRIPT_STOP_DRAIN_MARKER_PREFIX: &str = "stop-draining:";
const CLAUDE_WORKSPACE_TRUST_DENIED: &str =
    "Claude Code workspace trust was denied before the queued task was dispatched.";
const CLAUDE_WORKSPACE_TRUST_TIMED_OUT: &str =
    "Claude Code workspace trust timed out before the queued task was dispatched.";
const CLAUDE_WORKSPACE_TRUST_SELECTION_FAILED: &str =
    "Claude Code could not select the approved workspace trust option; no task text was dispatched. Retry after the trust dialog is fully displayed.";
const CLAUDE_WORKSPACE_TRUST_SELECTION_FAILED_PREFIX: &str =
    "startup-workspace-trust-selection-failed:";

/// The failure of a trust question that was denied or never answered: the person chose nothing wrong, so it ends the turn like a Stop.
pub fn claude_workspace_trust_declined(failure: &str) -> bool {
    failure == CLAUDE_WORKSPACE_TRUST_DENIED || failure == CLAUDE_WORKSPACE_TRUST_TIMED_OUT
}

/// A card that closed unanswered well before its own deadline was withdrawn,
/// because its turn was stopped; one that ran out of time was ignored.
pub fn claude_card_withdrawn(
    resolution: &crate::provider::ProviderNativeInteractionResolution,
    closes_at: std::time::Instant,
) -> bool {
    const DEADLINE_SLACK: std::time::Duration = std::time::Duration::from_secs(5);
    resolution.choice_id.is_none()
        && resolution.status == "timed_out"
        && std::time::Instant::now() + DEADLINE_SLACK < closes_at
}

fn claude_workspace_trust_failure(context_file: &str) -> Option<&'static str> {
    if claude_headless_workspace_trust_denied(context_file) {
        Some(CLAUDE_WORKSPACE_TRUST_DENIED)
    } else if claude_headless_workspace_trust_timed_out(context_file) {
        Some(CLAUDE_WORKSPACE_TRUST_TIMED_OUT)
    } else if claude_native_marker(context_file)
        .as_deref()
        .is_some_and(|marker| marker.starts_with(CLAUDE_WORKSPACE_TRUST_SELECTION_FAILED_PREFIX))
    {
        Some(CLAUDE_WORKSPACE_TRUST_SELECTION_FAILED)
    } else {
        None
    }
}

/// Delay between writing a prompt's visible text into the provider PTY and
/// sending the Enter keystroke, giving the terminal time to register the
/// (possibly multi-line, bracket-pasted) text before it is submitted. This
/// wait is taken between short app-lock holds by the async dispatch retry
/// loop rather than by sleeping inside the lock.
pub const CLAUDE_SUBMIT_DELAY_MS: u64 = 250;

pub struct ClaudeNativePromptInjection<'a> {
    pub id: &'a str,
    pub origin_prompt_id: &'a str,
    pub prompt: &'a str,
    pub hidden_system_context: &'a str,
    pub attachments: &'a [PromptAttachment],
    /// Renders the provider-switch handoff within the given byte room.
    pub context_handoff: &'a dyn Fn(usize) -> String,
}

impl ClaudeNativePromptInjection<'_> {
    /// A steer joins another prompt's running turn, so it is only ever typed into a busy Claude.
    fn steers_a_running_turn(&self) -> bool {
        self.origin_prompt_id != self.id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeNativeDispatchAttempt {
    Completed,
    AwaitingInjection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeWorkspaceTrustResolution {
    Approved,
    Denied,
    TimedOut,
    SelectionFailed,
}

pub const CLAUDE_NATIVE_CONTEXT_REJECTION_MESSAGE: &str = "Claude blocked the prompt because Chariox context delivery failed. Retry after the kernel is ready.";

const CLAUDE_HEADLESS_SUBMIT_RETRY_LIMIT: u8 = 10;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaudeNativeProcessOutcome {
    /// A managed Claude run reported Stop/SessionEnd this pass. The caller
    /// should drain its transcript once more after a short delay taken off the
    /// app lock, capturing the final assistant flush before settlement.
    pub needs_deferred_transcript_drain: bool,
    /// A Stop/SessionEnd arrived with no active prompt: the end of a turn the provider started
    /// itself, such as its notification about an ended background call.
    pub stopped_without_active_prompt: bool,
    /// Provider-native failure, settled by the caller's normal failure/substitution path.
    pub terminal_failure: Option<String>,
    /// Matched hook rejections, settled without retiring a healthy provider.
    pub rejected_prompts: Vec<crate::session::PromptQueueItem>,
}

/// Request to prepare live native handover context while reserving `reserved_bytes`
/// for mandatory path-only attachment references appended after the handover.
pub struct NativeContextRequest<'a> {
    pub session_id: &'a str,
    pub agent_id: &'a str,
    pub run_id: &'a str,
    pub prompt_id: &'a str,
    pub steering: bool,
    pub base: String,
    pub handoff_room: Option<usize>,
    pub reserved_bytes: usize,
}

/// Kernel-owned conversation policy for native-origin turns. The bridge only
/// wires its hidden hook context and acknowledgement into that shared policy.
pub trait NativePromptHandoffPolicy: Send + Sync {
    #[allow(
        clippy::too_many_arguments,
        reason = "Bind the protected hook replay to the turn and the dispatch's handoff room"
    )]
    fn prepare_context(
        &self,
        session_id: &str,
        agent_id: &str,
        run_id: &str,
        prompt_id: &str,
        steering: bool,
        base: String,
        handoff_room: Option<usize>,
    ) -> Result<String, DaemonError>;

    fn prepare_context_with_reserve(
        &self,
        request: NativeContextRequest<'_>,
    ) -> Result<String, DaemonError> {
        self.prepare_context(
            request.session_id,
            request.agent_id,
            request.run_id,
            request.prompt_id,
            request.steering,
            request.base,
            request.handoff_room,
        )
    }

    fn scrub_context(&self, _session_id: &str, context: String) -> Result<String, DaemonError> {
        Ok(context)
    }
    fn protect_inputs(
        &self,
        session_id: &str,
        prompt: String,
        hidden: String,
        attachments: Vec<PromptAttachment>,
    ) -> Result<(String, String, Vec<PromptAttachment>), DaemonError>;
    fn rejected(
        &self,
        session_id: &str,
        agent_id: &str,
        run_id: &str,
        prompt_id: &str,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError>;

    fn accepted(&self, session_id: &str, agent_id: &str, run_id: &str) -> Result<(), DaemonError>;

    /// The run's transcript produced `chunks`: a turn is working on it.
    fn note_turn_work(&self, run_id: &str, active_prompt: Option<&str>);

    /// The provider's Stop is about to complete `prompt`, the turn the run was on. What the turn
    /// still owes must be durable before its prompt is gone.
    fn turn_ends_at_stop(
        &self,
        session_id: &str,
        agent_id: &str,
        run_id: &str,
        prompt: &crate::session::PromptQueueItem,
    );
}

pub struct ProviderOutputClaudeNativeBridge<'a> {
    app: &'a mut DaemonApp,
    prompt_handoff: Option<&'a dyn NativePromptHandoffPolicy>,
    before_prompt_write: Option<&'a dyn Fn() -> Result<(), DaemonError>>,
}

/// Ctrl-U clears only a managed composer that Claude has not acknowledged.
/// Native user drafts and accepted turns keep the ordinary Ctrl-C path.
pub fn claude_native_pending_prompt_cancel_input(
    run: &RuntimeProviderRun,
    prompt_id: &str,
) -> &'static [u8] {
    let owned = run.provider() == "claude"
        && run.client_interface() == crate::provider::ProviderClientInterface::NativeTui
        && run
            .pty_env()
            .get("CHARIOX_CLAUDE_NATIVE_CONTEXT")
            .is_some_and(|context| {
                let retry = read_claude_headless_submit_retry(context);
                claude_native_marker(context).is_some_and(|marker| {
                    !marker.starts_with("accepted:")
                        && claude_native_dispatch_prompt_id(&marker) == Some(prompt_id)
                        && retry.prompt_id == prompt_id
                        && !retry.visible_prompt.is_empty()
                })
            });
    if owned {
        b"\x03\x15"
    } else {
        b"\x03"
    }
}

pub fn claude_native_recent_terminal_failure(provider_run: &RuntimeProviderRun) -> Option<String> {
    let context_file = provider_run
        .pty_env()
        .get("CHARIOX_CLAUDE_NATIVE_CONTEXT")?;
    let recent_failure_file = claude_permission_recent_file(context_file)?;
    let recent_failure = fs::read_to_string(recent_failure_file).ok()?;
    // The recent frame holds the model's own replies too: only a provider
    // error frame or limit dialog counts, never prose that mentions a limit.
    crate::provider::classify_provider_terminal_failure_output_text(
        provider_run.adapter_key(),
        &recent_failure,
    )
}

pub fn claude_native_history_source_attachment_id(
    app: &DaemonApp,
    session_id: &str,
    provider_run_id: &str,
    fallback_attachment_id: &str,
) -> String {
    app.terminal()
        .input_records()
        .into_iter()
        .rev()
        .find(|record| record.session_id == session_id && record.provider_run_id == provider_run_id)
        .map(|record| record.source_attachment_id)
        .unwrap_or_else(|| fallback_attachment_id.to_string())
}

/// The text typed into the Claude PTY: attachment mentions (never notes: those are hidden
/// context) plus the visible prompt.
pub fn claude_typed_prompt(prompt: &ClaudeNativePromptInjection<'_>, context_file: &str) -> String {
    let files: Vec<PromptAttachment> = prompt
        .attachments
        .iter()
        .filter(|attachment| !crate::prompt_notes::is_note(attachment))
        .cloned()
        .collect();
    let native_attachment_suffix =
        format_claude_native_attachment_prompt_suffix(&files, context_file);
    let visible = redact_native_hidden_instructions(prompt.prompt)
        .trim()
        .to_string();
    join_claude_context([native_attachment_suffix, visible])
}

fn claude_headless_prompt_input(
    prompt: &ClaudeNativePromptInjection<'_>,
    context_file: &str,
) -> String {
    normalize_claude_visible_prompt_for_headless(&claude_typed_prompt(prompt, context_file))
}

pub fn claude_headless_prompt_matches(expected: &str, observed: &str) -> bool {
    let normalize = |value: &str| value.replace("\r\n", "\n").replace('\r', "\n");
    let expected = normalize(expected);
    let observed = normalize(observed);
    let observed = observed.trim();
    if expected.trim() == observed {
        return true;
    }
    crate::provider::claude_native_pasted_prompt_body(observed)
        .is_some_and(|body| body == expected.trim())
}

pub fn claude_native_prompt_is_internal_control(prompt: &str) -> bool {
    crate::provider::ExternalProviderObservationPolicy::for_provider("claude")
        .user_prompt_is_internal_control(prompt)
}

fn claude_native_hook_prompt_is_internal_control(event: &Value, prompt: &str) -> bool {
    match crate::provider::claude_user_turn_origin(event) {
        crate::provider::ClaudeUserTurnOrigin::Person => false,
        crate::provider::ClaudeUserTurnOrigin::TaskNotification => true,
        crate::provider::ClaudeUserTurnOrigin::Unknown => {
            event.get("notification_context").and_then(Value::as_bool) == Some(true)
                || claude_native_prompt_is_internal_control(prompt)
        }
    }
}

fn claude_headless_dispatch_matches_prompt(
    context_file: &str,
    dispatch_prompt_id: &str,
    observed_prompt: &str,
) -> bool {
    let retry = read_claude_headless_submit_retry(context_file);
    retry.prompt_id == dispatch_prompt_id
        && !retry.visible_prompt.is_empty()
        && claude_headless_prompt_matches(&retry.visible_prompt, observed_prompt)
}

pub fn acknowledge_claude_headless_dispatch_from_hook_events(
    context_file: &str,
    events_file: &str,
    dispatch_prompt_id: &str,
    expects_delivery_receipt: bool,
) {
    if expects_delivery_receipt {
        return;
    }
    let raw = fs::read_to_string(events_file).unwrap_or_default();
    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event.get("hook_event_name").and_then(Value::as_str) != Some("UserPromptSubmit") {
            continue;
        }
        let Some(observed_prompt) = event
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
        else {
            continue;
        };
        if crate::provider::claude_user_turn_origin(&event)
            != crate::provider::ClaudeUserTurnOrigin::TaskNotification
            && claude_headless_dispatch_matches_prompt(
                context_file,
                dispatch_prompt_id,
                observed_prompt,
            )
        {
            write_claude_native_marker(context_file, &format!("accepted:{dispatch_prompt_id}"));
            return;
        }
    }
}

fn claude_transcript_paths_from_hook_events(events_file: &str) -> Vec<String> {
    let raw = fs::read_to_string(events_file).unwrap_or_default();
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|event| {
            event
                .get("transcript_path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(str::to_string)
        })
        .collect()
}

/// Claude queues a prompt typed while it answers another one; that record proves it received
/// the prompt, so the retries must not type it again.
pub fn record_claude_headless_enqueue(context_file: &str, enqueued_prompts: &[String]) {
    let retry = read_claude_headless_submit_retry(context_file);
    if retry.prompt_id.is_empty() || retry.queued_in_claude {
        return;
    }
    if enqueued_prompts.iter().any(|prompt| {
        claude_headless_dispatch_matches_prompt(context_file, &retry.prompt_id, prompt)
    }) {
        mark_claude_headless_prompt_queued(context_file);
    }
}

/// Whether Claude holds the dispatched prompt in its queue behind a turn that is still running.
pub fn claude_headless_prompt_queued_behind_running_turn(
    provider_run: &RuntimeProviderRun,
    prompt_id: &str,
) -> bool {
    let Some(context_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT") else {
        return false;
    };
    let retry = read_claude_headless_submit_retry(context_file);
    retry.prompt_id == prompt_id && retry.queued_in_claude
}

pub fn acknowledge_claude_headless_steering_enqueue(
    context_file: &str,
    active_prompt_id: Option<&str>,
    enqueued_prompts: &[String],
) {
    let Some(active_prompt_id) = active_prompt_id else {
        return;
    };
    let Some(marker) = claude_native_marker(context_file) else {
        return;
    };
    let Some(dispatch_prompt_id) = marker.strip_prefix("injected:") else {
        return;
    };
    if dispatch_prompt_id.is_empty() || dispatch_prompt_id == active_prompt_id {
        return;
    }
    if enqueued_prompts.iter().any(|prompt| {
        claude_headless_dispatch_matches_prompt(context_file, dispatch_prompt_id, prompt)
    }) {
        write_claude_native_marker(context_file, &format!("accepted:{dispatch_prompt_id}"));
    }
}

impl<'a> ProviderOutputClaudeNativeBridge<'a> {
    fn note_compaction_hook(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        context_file: &str,
        agent_id: &str,
        event_name: &str,
        event: &Value,
    ) -> Result<(), DaemonError> {
        let mut cursor = load_claude_transcript_cursor(context_file);
        let prompt_id = event
            .get("prompt_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let (number, state) = match event_name {
            "PreCompact" => {
                let Some(prompt_id) = prompt_id else {
                    crate::logging::warn_with_fields(
                        "daemon.claude_native",
                        "ignoring compaction start without a Claude prompt ID",
                        serde_json::json!({ "provider_run_id": provider_run_id }),
                    );
                    return Ok(());
                };
                let prompt = self
                    .app
                    .prompt_owner_active_prompt_for_agent(session_id, agent_id)?;
                (
                    cursor.start_compaction(prompt_id, prompt.as_ref().map(|prompt| prompt.id())),
                    ContextCompaction::Running {
                        started_at_ms: unix_epoch_ms(),
                    },
                )
            }
            "PostCompact" => {
                let Some(number) = prompt_id.and_then(|id| cursor.settle_compaction(id)) else {
                    crate::logging::info_with_fields(
                        "daemon.claude_native",
                        "dropping compaction summary without a matching running compaction",
                        serde_json::json!({
                            "provider_run_id": provider_run_id,
                            "claude_prompt_id": prompt_id,
                        }),
                    );
                    return Ok(());
                };
                (
                    Some(number),
                    ContextCompaction::Done {
                        summary: event
                            .get("compact_summary")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    },
                )
            }
            "StopFailure" => (
                prompt_id.and_then(|id| cursor.settle_compaction(id)),
                ContextCompaction::Failed {
                    reason: "Claude encountered an error before it finished compacting context."
                        .into(),
                },
            ),
            _ => return Ok(()),
        };
        if let Some(number) = number {
            save_claude_transcript_cursor(context_file, &cursor);
            self.publish_compaction(session_id, provider_run_id, number, state);
        }
        Ok(())
    }

    pub fn cancel_compaction(
        &mut self,
        run: &RuntimeProviderRun,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        let (Some(agent_id), Some(context_file)) = (
            run.agent_instance_id(),
            run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT"),
        ) else {
            return Ok(());
        };
        let session_id = run.session_id();
        if !self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .is_some_and(|prompt| {
                prompt.id() == prompt_id
                    && prompt.status() == crate::session::PromptStatus::Cancelling
            })
        {
            return Ok(());
        }
        let mut cursor = load_claude_transcript_cursor(context_file);
        let compactions = cursor.cancel_compactions(prompt_id);
        if compactions.is_empty() {
            return Ok(());
        }
        save_claude_transcript_cursor(context_file, &cursor);
        for number in compactions {
            self.publish_compaction(
                session_id,
                run.id(),
                number,
                ContextCompaction::Failed {
                    reason: "The turn was cancelled before Claude finished compacting context."
                        .into(),
                },
            );
        }
        Ok(())
    }

    fn publish_compaction(
        &self,
        session_id: &str,
        provider_run_id: &str,
        number: u64,
        state: ContextCompaction,
    ) {
        ProviderOutputFanout::new(self.app).fan_out(
            session_id,
            provider_run_id,
            TerminalOutputKind::ContextCompacted,
            Some(format!(
                "claude-transcript:{provider_run_id}:{}",
                transcript::compaction_merge_key_suffix(number)
            )),
            self.app.attachments.list_session_attachment_ids(session_id),
            state.to_text().as_bytes(),
        );
    }

    pub fn new(app: &'a mut DaemonApp) -> Self {
        Self {
            app,
            prompt_handoff: None,
            before_prompt_write: None,
        }
    }

    fn scrub_context(&self, session_id: &str, text: String) -> Result<String, DaemonError> {
        match self.prompt_handoff {
            Some(policy) => policy.scrub_context(session_id, text),
            None => Ok(text),
        }
    }

    pub fn with_prompt_handoff(mut self, policy: &'a dyn NativePromptHandoffPolicy) -> Self {
        self.prompt_handoff = Some(policy);
        self
    }

    /// Runs directly before the prompt's text is first typed into Claude, not while an
    /// attempt only waits, for a permission for example. Its error stops the write.
    pub fn with_before_prompt_write(
        mut self,
        before: &'a dyn Fn() -> Result<(), DaemonError>,
    ) -> Self {
        self.before_prompt_write = Some(before);
        self
    }

    pub fn process(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        provider_run: &RuntimeProviderRun,
        native_interaction_bridge: Option<std::sync::Arc<dyn ProviderNativeInteractionBridge>>,
    ) -> Result<ClaudeNativeProcessOutcome, DaemonError> {
        let mut outcome = ClaudeNativeProcessOutcome::default();
        self.refresh_session_start(provider_run_id)?;
        let Some(agent_id) = provider_run.agent_instance_id().map(str::to_string) else {
            return Ok(outcome);
        };
        let Some(events_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_EVENTS") else {
            return Ok(outcome);
        };
        let Some(context_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT") else {
            return Ok(outcome);
        };

        if let Some(message) = claude_workspace_trust_failure(context_file) {
            outcome.terminal_failure = Some(message.to_string());
            return Ok(outcome);
        }
        if let Some(resolution) =
            self.process_pending_claude_workspace_trust(provider_run_id, context_file)?
        {
            if resolution != ClaudeWorkspaceTrustResolution::Approved {
                outcome.terminal_failure =
                    claude_workspace_trust_failure(context_file).map(str::to_string);
                return Ok(outcome);
            }
        }
        // A trust reply can arrive after the specialized mailbox read above.
        // Leave it there for the next pass, rather than consuming it below as
        // generic permission input and losing the denial's terminal outcome.
        if claude_headless_workspace_trust_interaction_id(context_file).is_some() {
            return Ok(outcome);
        }

        let resolving_permission = claude_native_marker(context_file)
            .as_deref()
            .is_some_and(|value| value.starts_with("permission:"));
        let resolved_prompt_marker = if resolving_permission {
            self.app
                .prompt_owner_active_prompt_for_agent(session_id, &agent_id)?
                .map(|prompt| format!("permission-resolved:{}", prompt.id()))
        } else {
            None
        };
        for input in take_claude_permission_inputs(context_file) {
            self.app
                .write_provider_pty_input_for_runtime(provider_run_id, &input)?;
            if resolving_permission {
                write_claude_native_marker(
                    context_file,
                    resolved_prompt_marker.as_deref().unwrap_or_default(),
                );
            }
        }
        if let Some(settled) = self.process_pending_claude_stop(
            session_id,
            provider_run_id,
            &agent_id,
            context_file,
            provider_run.provider() == "claude-headless",
            false,
        )? {
            outcome.needs_deferred_transcript_drain = !settled;
            outcome.terminal_failure = self
                .app
                .providers
                .get_run(provider_run_id)
                .ok()
                .and_then(|run| run.terminal_diagnostic().map(str::to_string));
            return Ok(outcome);
        }
        self.resume_typed_native_command(session_id, &agent_id, provider_run, context_file)?;
        self.inject_pending_prompt(
            session_id,
            provider_run_id,
            &agent_id,
            context_file,
            provider_run,
        )?;
        self.consume_accepted_failed_request_context(session_id, &agent_id, context_file)?;
        if let Some(failure) =
            self.drain_known_claude_transcripts(session_id, provider_run_id, context_file)?
        {
            outcome.terminal_failure = Some(failure);
            return Ok(outcome);
        }
        self.process_claude_account_usage(provider_run)?;

        let events_path = std::path::Path::new(events_file);
        let raw = fs::read_to_string(events_path).unwrap_or_default();
        if raw.trim().is_empty() {
            return Ok(outcome);
        }
        let _ = fs::write(events_path, "");
        let runtime_attachment_id = self
            .app
            .attachments
            .list_session_attachment_ids(session_id)
            .into_iter()
            .next();

        for line in raw.lines().filter(|line| !line.trim().is_empty()) {
            let Ok(event) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(transcript_path) = event
                .get("transcript_path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                if let Some(failure) = self.drain_claude_transcript(
                    session_id,
                    provider_run_id,
                    context_file,
                    transcript_path,
                )? {
                    outcome.terminal_failure = Some(failure);
                    return Ok(outcome);
                }
            }
            let event_name = event
                .get("hook_event_name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if event_name == "CharioxNativeSkillRedirected" {
                self.accept_typed_native_redirect(
                    session_id,
                    &agent_id,
                    provider_run,
                    context_file,
                    &event,
                )?;
                continue;
            }
            if event_name == "CharioxContextFailed" {
                let failed = self
                    .failed_context_delivery(
                        session_id,
                        &agent_id,
                        provider_run_id,
                        context_file,
                        &event,
                    )?
                    .or(self.failed_typed_native_command(
                        session_id,
                        &agent_id,
                        context_file,
                        &event,
                    )?);
                if let Some(prompt_id) = failed {
                    if let Some(policy) = self.prompt_handoff {
                        if let Some(prompt) =
                            policy.rejected(session_id, &agent_id, provider_run_id, &prompt_id)?
                        {
                            outcome.rejected_prompts.push(prompt);
                        }
                    }
                }
                continue;
            }
            if matches!(event_name, "PreCompact" | "PostCompact") {
                self.note_compaction_hook(
                    session_id,
                    provider_run_id,
                    context_file,
                    &agent_id,
                    event_name,
                    &event,
                )?;
                continue;
            }
            if event_name == "CharioxContextDelivered" {
                self.accept_context_delivery(
                    session_id,
                    &agent_id,
                    provider_run_id,
                    context_file,
                    &event,
                )?;
                continue;
            }
            if event_name == "UserPromptSubmit" {
                if context_delivery::request_expired(&event) {
                    self.bind_expired_managed_context_failure(
                        session_id,
                        &agent_id,
                        provider_run_id,
                        context_file,
                        &event,
                    )?;
                    continue;
                }
                clear_claude_hook_permission_tombstone(context_file);
                let Some(prompt) = event
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|prompt| !prompt.is_empty())
                else {
                    continue;
                };
                let active_prompt = self
                    .app
                    .prompt_owner_active_prompt_for_agent(session_id, &agent_id)?;
                let marker = claude_native_marker(context_file);
                let dispatch_prompt_id = marker
                    .as_deref()
                    .and_then(claude_native_dispatch_prompt_id)
                    .map(str::to_string);
                if let Some(dispatch_prompt_id) = dispatch_prompt_id.as_deref() {
                    // Idle submissions acknowledge through UserPromptSubmit.
                    // A busy Claude run records steering as a native queue
                    // enqueue instead, but some versions also emit this hook;
                    // only accept that steering hook when its prompt matches
                    // the exact text Chariox injected. Check managed dispatch
                    // before internal-control filtering so a person who submits
                    // `<task-notification>...` through Chariox keeps their prompt.
                    let matches_managed_dispatch = crate::provider::claude_user_turn_origin(&event)
                        != crate::provider::ClaudeUserTurnOrigin::TaskNotification
                        && claude_headless_dispatch_matches_prompt(
                            context_file,
                            dispatch_prompt_id,
                            prompt,
                        );
                    if matches_managed_dispatch {
                        // The official hook waits for this turn's response even
                        // when a managed dispatch already staged hidden context.
                        let context = if let Some(policy) = self.prompt_handoff {
                            let Some(active) = active_prompt.as_ref() else {
                                continue;
                            };
                            let inputs = hidden_context::load_managed_inputs(context_file)?;
                            if inputs.prompt_id != dispatch_prompt_id
                                || inputs.origin_prompt_id != active.id()
                            {
                                continue;
                            }
                            let prepared = self.prepare_managed_base_context(
                                session_id,
                                provider_run,
                                &ClaudeNativePromptInjection {
                                    id: &inputs.prompt_id,
                                    origin_prompt_id: &inputs.origin_prompt_id,
                                    prompt: &inputs.prompt,
                                    hidden_system_context: &inputs.hidden_system_context,
                                    attachments: &inputs.attachments,
                                    context_handoff: &|_| String::new(),
                                },
                            )?;
                            let base = crate::provider::fit_claude_native_hidden_context(
                                provider_run_id,
                                join_claude_context([
                                    prepared.mandatory_base(),
                                    inputs.skill_context,
                                ]),
                            )?;
                            let reserved_bytes = prepared
                                .path_only_reserved(context_file, &|text| {
                                    policy.scrub_context(session_id, text)
                                })?;
                            let mandatory =
                                policy.prepare_context_with_reserve(NativeContextRequest {
                                    session_id,
                                    agent_id: &agent_id,
                                    run_id: provider_run_id,
                                    prompt_id: dispatch_prompt_id,
                                    steering: inputs.prompt_id != inputs.origin_prompt_id,
                                    base,
                                    handoff_room: inputs.handoff_room,
                                    reserved_bytes,
                                })?;
                            prepared.finish(provider_run_id, mandatory, context_file, &|text| {
                                policy.scrub_context(session_id, text)
                            })?
                        } else {
                            fs::read_to_string(context_file).map_err(|error| {
                                DaemonError::ProviderProtocol {
                                    provider_run_id: provider_run_id.to_string(),
                                    operation: "claude_hidden_context_read",
                                    message: error.to_string(),
                                }
                            })?
                        };
                        crate::provider::ensure_claude_native_hidden_context_fits(
                            provider_run_id,
                            &context,
                        )?;
                        self.clear_unsent_cancellation_notices_if_omitted(
                            session_id,
                            &agent_id,
                            dispatch_prompt_id,
                            &context,
                        )?;
                        if let Some(request_id) =
                            event.get("hook_context_request_id").and_then(Value::as_str)
                        {
                            if provider_run
                                .pty_env()
                                .get("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS")
                                .is_some_and(|v| v == "1")
                            {
                                let Some(active) = active_prompt.as_ref() else {
                                    continue;
                                };
                                // A steering dispatch names its active target separately.
                                // A late cancelled ordinary dispatch must not bind to a new turn.
                                if dispatch_prompt_id != active.id()
                                    && fs::read_to_string(format!("{context_file}.approval-origin"))
                                        .ok()
                                        .as_deref()
                                        .map(str::trim)
                                        != Some(active.id())
                                {
                                    continue;
                                }
                                let redirect = typed_prompt::typed_native_redirect(
                                    context_file,
                                    dispatch_prompt_id,
                                )?;
                                context_delivery::stage(
                                    context_file,
                                    request_id,
                                    provider_run_id,
                                    dispatch_prompt_id,
                                    active.id(),
                                    if redirect.is_some() {
                                        context_delivery::DeliveryOrigin::TypedRedirect
                                    } else {
                                        context_delivery::DeliveryOrigin::Managed
                                    },
                                    redirect.unwrap_or_default(),
                                )?;
                                write_claude_hook_context_response(
                                    context_file,
                                    request_id,
                                    &context,
                                )?;
                                continue;
                            }
                            write_claude_hook_context_response(context_file, request_id, &context)?;
                        }
                        write_claude_native_marker(
                            context_file,
                            &format!("accepted:{dispatch_prompt_id}"),
                        );
                        if crate::provider::claude_hidden_context_carries_owner_cancellations(
                            &context,
                        ) {
                            self.mark_cancellation_notice_turn_delivered(
                                session_id,
                                &agent_id,
                                dispatch_prompt_id,
                            );
                        }
                        self.consume_accepted_failed_request_context(
                            session_id,
                            &agent_id,
                            context_file,
                        )?;
                        continue;
                    }
                }
                // Claude emits a synthetic UserPromptSubmit hook for interrupts and
                // background task notifications. Respect explicit origin fields so a
                // person who types `<task-notification>` keeps their own words, while
                // provider-originated notifications never create a person turn.
                if claude_native_hook_prompt_is_internal_control(&event, prompt) {
                    if let Some(request_id) =
                        event.get("hook_context_request_id").and_then(Value::as_str)
                    {
                        write_claude_hook_context_response(context_file, request_id, "")?;
                    }
                    continue;
                }
                if dispatch_prompt_id.is_some() && active_prompt.is_some() {
                    continue;
                }
                let hook_request_id = event.get("hook_context_request_id").and_then(Value::as_str);
                let hook_context = if hook_request_id.is_some() {
                    let base = crate::agent::with_agent_instructions(
                        self.app
                            .durable_state
                            .agent_instructions(&agent_id)?
                            .as_ref(),
                        "",
                    );
                    let context = match self.prompt_handoff {
                        Some(policy) => policy.prepare_context(
                            session_id,
                            &agent_id,
                            provider_run_id,
                            "",
                            false,
                            base,
                            None,
                        )?,
                        None => base,
                    };
                    let context = crate::provider::fit_claude_native_hidden_context(
                        provider_run_id,
                        context,
                    )?;
                    fs::write(context_file, &context).map_err(|error| {
                        DaemonError::ProviderProtocol {
                            provider_run_id: provider_run_id.to_string(),
                            operation: "claude_hidden_context_write",
                            message: error.to_string(),
                        }
                    })?;
                    Some(context)
                } else {
                    None
                };
                // Preparation may itself exceed the official hook's response wait.
                if context_delivery::request_expired(&event) {
                    continue;
                }
                let Some(runtime_attachment_id) = runtime_attachment_id.as_deref() else {
                    continue;
                };
                let history_source_attachment_id = claude_native_history_source_attachment_id(
                    self.app,
                    session_id,
                    provider_run_id,
                    runtime_attachment_id,
                );
                let attachments = extract_claude_native_prompt_attachments(
                    prompt,
                    provider_run.working_directory().map(PathBuf::as_path),
                );
                let outcome = self.app.record_native_prompt_started_with_attachments(
                    session_id,
                    runtime_attachment_id,
                    &history_source_attachment_id,
                    &agent_id,
                    prompt,
                    attachments,
                )?;
                let (hook_context, typed_skills) = match (&outcome, hook_context) {
                    (
                        crate::session::PromptSubmissionOutcome::Started { prompt: started },
                        Some(context),
                    ) => {
                        let typed = match self.typed_skill_context(
                            session_id,
                            &agent_id,
                            provider_run,
                            started,
                            context,
                        ) {
                            Ok(typed) => typed,
                            Err(error) => {
                                self.skills_not_delivered(session_id, provider_run, &error);
                                if let Some(request_id) = hook_request_id {
                                    context_delivery::stage(
                                        context_file,
                                        request_id,
                                        provider_run_id,
                                        started.id(),
                                        started.id(),
                                        context_delivery::DeliveryOrigin::Native,
                                        Vec::new(),
                                    )?;
                                    permission::write_claude_hook_context_rejection(context_file, request_id,
                                        &format!("Skills were not delivered: {error}. Refresh Skills and retry."), false)?;
                                }
                                continue;
                            }
                        };
                        if let (Some(command), Some(request_id)) =
                            (typed.native_command.as_deref(), hook_request_id)
                        {
                            self.stage_typed_native_command(
                                context_file,
                                request_id,
                                started,
                                command,
                                &typed.context,
                                &typed.loads,
                            )?;
                            continue;
                        }
                        (Some(typed.context), typed.loads)
                    }
                    (_, context) => (context, Vec::new()),
                };
                let native_started = matches!(
                    &outcome,
                    crate::session::PromptSubmissionOutcome::Started { .. }
                );
                if let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome {
                    fs::write(format!("{context_file}.approval-origin"), prompt.id()).map_err(
                        |error| DaemonError::LocalTransport {
                            operation: "claude_approval_origin",
                            message: error.to_string(),
                        },
                    )?;
                    write_claude_native_marker(context_file, &format!("native:{}", prompt.id()));
                    // Typed in Claude's own terminal: no injection hands it over, so
                    // the hook is where a stopped turn's fence ends.
                    release_claude_cancelled_turn(context_file, prompt.id());
                }
                if let (Some(request_id), Some(context)) =
                    (hook_request_id, hook_context.as_deref())
                {
                    // Reply with the protected packet just prepared, never a
                    // mutable cache reread or an empty fallback after read failure.
                    if native_started
                        && provider_run
                            .pty_env()
                            .get("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS")
                            .is_some_and(|v| v == "1")
                    {
                        let active = self
                            .app
                            .prompt_owner_active_prompt_for_agent(session_id, &agent_id)?;
                        let prompt_id = match active.as_ref() {
                            Some(prompt) => prompt.id(),
                            None => return Err(DaemonError::LocalTransport {
                                operation: "claude_context_delivery",
                                message:
                                    "Native accepted prompt disappeared before its hook response"
                                        .into(),
                            }),
                        };
                        context_delivery::stage(
                            context_file,
                            request_id,
                            provider_run_id,
                            prompt_id,
                            prompt_id,
                            context_delivery::DeliveryOrigin::Native,
                            typed_skills,
                        )?;
                        write_claude_hook_context_response(context_file, request_id, context)?;
                        continue;
                    }
                    write_claude_hook_context_response(context_file, request_id, context)?;
                    if native_started {
                        if let Some(policy) = self.prompt_handoff {
                            policy.accepted(session_id, &agent_id, provider_run_id)?;
                        }
                    }
                }
            } else if event_name == "StopFailure" {
                self.note_compaction_hook(
                    session_id,
                    provider_run_id,
                    context_file,
                    &agent_id,
                    event_name,
                    &event,
                )?;
                outcome.terminal_failure = crate::provider::claude_native_stop_failure(&event);
                return Ok(outcome);
            } else if event_name == "SessionEnd"
                && crate::runtime::process_resources::outside_ended_for_key(provider_run_id)
            {
                // Claude shuts down because a stop from Health ended its tree,
                // not because the turn finished: the process exit settles it.
                continue;
            } else if matches!(event_name, "Stop" | "SessionEnd") {
                // Stop is the authoritative settlement signal for every
                // managed Claude interface. Drain now and once more after a
                // short off-lock delay because the final transcript flush can
                // trail the hook event.
                if let Some(failure) =
                    self.drain_known_claude_transcripts(session_id, provider_run_id, context_file)?
                {
                    outcome.terminal_failure = Some(failure);
                    return Ok(outcome);
                }
                if let Some(active_prompt) = self
                    .app
                    .prompt_owner_active_prompt_for_agent(session_id, &agent_id)?
                {
                    write_claude_native_marker(
                        context_file,
                        &format!(
                            "{CLAUDE_TRANSCRIPT_STOP_DRAIN_MARKER_PREFIX}{}:{}",
                            active_prompt.id(),
                            unix_epoch_ms()
                        ),
                    );
                    outcome.needs_deferred_transcript_drain = true;
                } else {
                    outcome.stopped_without_active_prompt = true;
                    let _ = fs::write(context_file, "");
                    write_claude_native_marker(context_file, "");
                }
                continue;
            } else if matches!(event_name, "PreToolUse" | "PermissionRequest") {
                self.resolve_permission_event(
                    session_id,
                    provider_run_id,
                    &agent_id,
                    context_file,
                    provider_run,
                    native_interaction_bridge.clone(),
                    &event,
                )?;
            }
        }
        outcome.terminal_failure =
            self.drain_known_claude_transcripts(session_id, provider_run_id, context_file)?;
        Ok(outcome)
    }

    pub fn process_claude_account_usage(
        &mut self,
        provider_run: &RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let Some(path) = provider_run.pty_env().get("CHARIOX_CLAUDE_USAGE_FILE") else {
            return Ok(());
        };
        let path = std::path::Path::new(path);
        let consumed_path = path.with_extension("consuming");
        if fs::rename(path, &consumed_path).is_err() {
            return Ok(());
        }
        let raw = fs::read_to_string(&consumed_path).unwrap_or_default();
        let _ = fs::remove_file(&consumed_path);
        if raw.trim().is_empty() {
            return Ok(());
        }
        let Ok(value) = serde_json::from_str(&raw) else {
            return Ok(());
        };
        if let Some((used, limit)) = crate::provider::claude_status_line_context_usage(&value) {
            let mut usage = self.app.providers.get_run(provider_run.id())?.usage();
            usage.context_tokens = Some(used);
            usage.context_window = Some(limit);
            let run = self
                .app
                .providers
                .record_observed_usage(provider_run.id(), usage)?;
            self.app.update_provider_run_projection(run);
        }
        let Some(snapshot) = crate::provider::claude_status_line_usage_snapshot(&value) else {
            return Ok(());
        };
        // As for structured output, leased quota belongs to the home account.
        // A worker must neither resolve nor modify its own profile for it.
        if self
            .app
            .provider_run_projection
            .is_leased_provider_run(provider_run.id())
        {
            return Ok(());
        }
        let account_owner_user_id =
            crate::account_profile::provider_account_authority_owner_user_id(
                &self.app.config,
                provider_run.owner_user_id(),
            );
        self.app.provider_account_profiles.update_usage(
            &account_owner_user_id,
            provider_run.provider(),
            provider_run.account_profile(),
            snapshot.with_reading_source("event"),
        )?;
        Ok(())
    }

    pub fn finish_deferred_stop(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        provider_run: &RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(());
        };
        let Some(context_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT") else {
            return Ok(());
        };
        let _ = self.process_pending_claude_stop(
            session_id,
            provider_run_id,
            agent_id,
            context_file,
            provider_run.provider() == "claude-headless",
            true,
        )?;
        Ok(())
    }

    /// The final transcript flush of a turn that ended with no active prompt.
    pub fn drain_transcripts_after_stop(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        provider_run: &RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let Some(context_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT") else {
            return Ok(());
        };
        self.drain_known_claude_transcripts(session_id, provider_run_id, context_file)?;
        Ok(())
    }

    fn process_pending_claude_stop(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        context_file: &str,
        mark_next_headless_prompt_ready: bool,
        force: bool,
    ) -> Result<Option<bool>, DaemonError> {
        let Some((prompt_id, stopped_at_ms)) = claude_transcript_stop_drain_marker(context_file)
        else {
            return Ok(None);
        };
        self.drain_known_claude_transcripts(session_id, provider_run_id, context_file)?;
        if !force && unix_epoch_ms().saturating_sub(stopped_at_ms) < CLAUDE_TRANSCRIPT_STOP_DRAIN_MS
        {
            return Ok(Some(false));
        }
        let active_prompt = self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?;
        if active_prompt
            .as_ref()
            .is_some_and(|active_prompt| active_prompt.id() != prompt_id)
        {
            crate::logging::warn_with_fields(
                "daemon.claude_headless",
                "ignored stale deferred stop settlement",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "stopped_prompt_id": prompt_id,
                    "active_prompt_id": active_prompt.as_ref().map(|prompt| prompt.id()),
                }),
            );
            write_claude_native_marker(context_file, "");
            return Ok(Some(true));
        }
        self.complete_native_prompt_after_stop(
            session_id,
            provider_run_id,
            agent_id,
            context_file,
            mark_next_headless_prompt_ready,
        )?;
        Ok(Some(true))
    }

    fn complete_native_prompt_after_stop(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        context_file: &str,
        mark_next_headless_prompt_ready: bool,
    ) -> Result<(), DaemonError> {
        if let Some(prompt) = self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
        {
            // The Stop hook acknowledges provider I/O. The cancellation owner
            // still has to confirm physical child and tool settlement.
            if prompt.status() == crate::session::PromptStatus::Cancelling {
                return Ok(());
            }
            if let Some(policy) = self.prompt_handoff {
                policy.turn_ends_at_stop(session_id, agent_id, provider_run_id, &prompt);
            }
            self.app
                .complete_active_prompt(session_id, agent_id, Some(provider_run_id))?;
            if let Ok(run) = self.app.providers.get_run(provider_run_id) {
                clear_claude_context_delivery_for_settled_prompt(&run, prompt.id());
            }
        }
        let _ = fs::write(context_file, "");
        write_claude_native_marker(context_file, "");
        if mark_next_headless_prompt_ready {
            if let Some(next_prompt) = self
                .app
                .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            {
                crate::logging::debug_with_fields(
                    "daemon.claude_headless",
                    "marked post-stop queued prompt ready",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "agent_id": agent_id,
                        "prompt_id": next_prompt.id(),
                    }),
                );
                write_claude_native_marker(
                    context_file,
                    &format!("post-stop-ready:{}", next_prompt.id()),
                );
            }
        }
        Ok(())
    }

    pub fn drain_known_claude_transcripts(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        context_file: &str,
    ) -> Result<Option<String>, DaemonError> {
        let mut terminal_failure = None;
        let paths = known_claude_transcript_paths(context_file);
        for path in paths {
            terminal_failure = terminal_failure.or(self.drain_claude_transcript(
                session_id,
                provider_run_id,
                context_file,
                &path,
            )?);
        }
        Ok(terminal_failure)
    }

    pub fn drain_claude_transcript(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        context_file: &str,
        transcript_path: &str,
    ) -> Result<Option<String>, DaemonError> {
        let provider_run = self.app.providers.get_run(provider_run_id)?;
        append_claude_headless_debug(context_file, "transcript_drain", transcript_path);
        let Some(location) =
            crate::provider::provider_reported_transcript_location(&provider_run, transcript_path)
        else {
            crate::logging::warn_with_fields(
                "daemon.claude_headless",
                "provider transcript outside managed bindings",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                }),
            );
            return Ok(None);
        };
        remember_claude_transcript_path(context_file, &location.to_string_lossy());
        // Claude writes the file with its first message: until then there is nothing to read.
        let Some(transcript_path) =
            crate::provider::provider_reported_transcript_on_kernel(&provider_run, transcript_path)
        else {
            return Ok(None);
        };
        let path = transcript_path.path.to_string_lossy().into_owned();
        let mut cursor = load_claude_transcript_cursor(context_file);
        if transcript_path
            .len()
            .is_some_and(|length| cursor.unchanged_since_last_read(&path, length))
        {
            return Ok(None);
        }
        let Ok(raw) = transcript_path.read() else {
            return Ok(None);
        };
        append_claude_headless_debug(
            context_file,
            "transcript_read",
            &format!("{path} {} bytes", raw.len()),
        );
        let active_prompt = self
            .app
            .providers
            .get_run(provider_run_id)
            .ok()
            .and_then(|run| run.agent_instance_id().map(str::to_string))
            .and_then(|agent_id| {
                self.app
                    .prompt_owner_active_prompt_for_agent(session_id, &agent_id)
                    .ok()
                    .flatten()
            });
        // The tail of a stopped turn is read and dropped, until another
        // prompt is handed to Claude.
        let turn_cutoff_ms = active_prompt
            .as_ref()
            .map(|prompt| prompt.created_at_ms())
            .or_else(|| {
                self.app
                    .providers
                    .get_run(provider_run_id)
                    .ok()
                    .map(|run| run.started_at_ms())
            });
        let minimum_timestamp_ms = match claude_stopped_turn(
            context_file,
            active_prompt.as_ref().map(|prompt| prompt.id()),
        ) {
            StoppedTurn::None => turn_cutoff_ms,
            StoppedTurn::Dropping => Some(u64::MAX),
            StoppedTurn::ReleasedAt(released_at_ms) => {
                Some(turn_cutoff_ms.unwrap_or_default().max(released_at_ms))
            }
        };
        let drain = drain_claude_transcript_raw_since(
            &path,
            &raw,
            &mut cursor,
            minimum_timestamp_ms,
            unix_epoch_ms(),
        );
        cursor.note_read_length(&path, raw.len() as u64);
        save_claude_transcript_cursor(context_file, &cursor);
        if drain.unbound_compaction_summaries > 0 {
            crate::logging::info_with_fields(
                "daemon.claude_native",
                "dropping transcript compaction summaries without a Claude prompt ID",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "count": drain.unbound_compaction_summaries,
                }),
            );
        }
        let terminal_failure = drain.terminal_failure.clone();
        let active_prompt_id = active_prompt.as_ref().map(|prompt| prompt.id().to_string());
        record_claude_headless_enqueue(context_file, &drain.enqueued_prompts);
        acknowledge_claude_headless_steering_enqueue(
            context_file,
            active_prompt_id.as_deref(),
            &drain.enqueued_prompts,
        );
        if drain.user_denied_tool_use {
            if let Some(prompt_id) = active_prompt_id.as_deref() {
                local_denial::settle_denial_in_claude_dialog(
                    context_file,
                    provider_run_id,
                    prompt_id,
                );
            }
        }
        if drain.chunks.is_empty()
            && drain.assistant_message_ids.is_empty()
            && drain.terminal_assistant_message_ids.is_empty()
            && drain.session_id.is_none()
            && drain.model.is_none()
        {
            return Ok(terminal_failure);
        }

        let mut metadata = ProviderPromptSignalBatch::default();
        if let Some(session_id) = drain.session_id {
            metadata.resolved_resume_state =
                Some(ProviderResumeState::from_claude_session_id(session_id));
        }
        if let Some(model) = drain.model {
            metadata.resolved_model = Some(model);
            metadata.resolved_model_source = Some("claude.transcript");
        }
        if metadata.resolved_resume_state.is_some() || metadata.resolved_model.is_some() {
            self.app
                .providers
                .apply_structured_output_metadata(provider_run_id, &metadata)?;
            if let Ok(run) = self.app.providers.get_run(provider_run_id) {
                super::provider_output_resume::persist_resolved_resume_state(
                    self.app, &run, &metadata,
                )?;
                self.app.update_provider_run_projection(run);
            }
        }

        let recipient_attachment_ids = self.app.attachments.list_session_attachment_ids(session_id);
        if let Some(policy) = self.prompt_handoff {
            if drain
                .chunks
                .iter()
                .any(|chunk| crate::app::is_work_of_a_turn(&chunk.kind, chunk.text.as_bytes()))
            {
                policy.note_turn_work(provider_run_id, active_prompt_id.as_deref());
            }
        }
        let fanout = ProviderOutputFanout::new(self.app);
        let mut saw_response_content = false;
        let mut saw_runtime_activity = false;
        for mut chunk in drain.chunks {
            if chunk.text.is_empty() {
                continue;
            }
            if crate::provider::classify_provider_terminal_failure_output_text(
                provider_run.adapter_key(),
                &chunk.text,
            )
            .is_some()
            {
                chunk.kind = TerminalOutputKind::ProviderError;
            }
            if chunk.kind == TerminalOutputKind::ProviderTool {
                crate::transport::flow_control::note_prompt_tool_output(
                    self.app,
                    provider_run_id,
                    Some(&chunk.merge_key_suffix),
                    chunk.text.as_bytes(),
                );
            }
            if matches!(
                chunk.kind,
                TerminalOutputKind::ProviderOutput | TerminalOutputKind::ProviderReasoning
            ) {
                saw_response_content = true;
            }
            if matches!(
                chunk.kind,
                TerminalOutputKind::ProviderOutput
                    | TerminalOutputKind::ProviderReasoning
                    | TerminalOutputKind::ProviderTool
                    | TerminalOutputKind::ProviderStatus
            ) {
                saw_runtime_activity = true;
            }
            // A text block streamed from the terminal replaces its live row.
            if chunk.kind == TerminalOutputKind::ProviderOutput
                && chunk.merge_key_suffix.starts_with("assistant:")
            {
                let live_row = match live_reply::adopt(provider_run_id, &chunk.text) {
                    Adoption::Streamed { merge_key_suffix } => Some(format!(
                        "claude-transcript:{provider_run_id}:{merge_key_suffix}"
                    )),
                    Adoption::NotStreamed => self.live_row_streamed_before_a_restart(
                        session_id,
                        &provider_run,
                        active_prompt_id.as_deref(),
                        &chunk.text,
                    ),
                };
                if let Some(merge_key) = live_row {
                    if let Some(context_file) =
                        provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT")
                    {
                        awaiting_rows::note_replaced(context_file, &merge_key);
                        // Whoever completed it, a redraw of this block must not stream it again.
                        if let Some(key) =
                            merge_key.strip_prefix(&format!("claude-transcript:{provider_run_id}:"))
                        {
                            reader_state::mark_done(context_file, key, Some(&chunk.text));
                        }
                    }
                    live_reply::refresh_taken(provider_run_id);
                    fanout.fan_out_live_reply_replacement(
                        session_id,
                        provider_run_id,
                        merge_key,
                        recipient_attachment_ids.clone(),
                        &chunk.text,
                    );
                    continue;
                }
            }
            fanout.fan_out(
                session_id,
                provider_run_id,
                chunk.kind,
                Some(format!(
                    "claude-transcript:{provider_run_id}:{}",
                    chunk.merge_key_suffix
                )),
                recipient_attachment_ids.clone(),
                chunk.text.as_bytes(),
            );
        }
        if saw_response_content {
            crate::transport::flow_control::note_prompt_response_content(self.app, provider_run_id);
        } else if saw_runtime_activity {
            crate::transport::flow_control::note_prompt_output(self.app, provider_run_id);
        }
        if terminal_failure.is_none() {
            let terminal_assistant_turn_completed =
                !drain.terminal_assistant_message_ids.is_empty();
            for message_id in drain.assistant_message_ids {
                ProviderOutputFanout::new(self.app).record_assistant_message_completion(
                    session_id,
                    provider_run_id,
                    recipient_attachment_ids.clone(),
                    &message_id,
                    unix_epoch_ms(),
                );
            }
            if terminal_assistant_turn_completed {
                crate::transport::flow_control::mark_prompt_completion_recorded(
                    self.app,
                    provider_run_id,
                );
            }
        }
        if let Some(failure) = terminal_failure.as_deref() {
            let run = self
                .app
                .providers
                .record_terminal_diagnostic(provider_run_id, failure.to_string())?;
            self.app.update_provider_run_projection(run);
        }
        Ok(terminal_failure)
    }

    pub fn process_terminal_output(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        provider_run: &RuntimeProviderRun,
        native_interaction_bridge: Option<std::sync::Arc<dyn ProviderNativeInteractionBridge>>,
        rendered: &str,
    ) -> Result<(), DaemonError> {
        let Some(context_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT") else {
            return Ok(());
        };
        let visible = claude_rendered_permission_visible(rendered);
        if !rendered.is_empty() {
            if provider_run.provider() == "claude-headless" {
                append_claude_headless_debug(context_file, "pty", rendered);
            }
            self.drain_known_claude_transcripts(session_id, provider_run_id, context_file)?;
        }
        // One append per drain: a second append of the same drain would repeat
        // its literal spaces.
        let mut recent = None;
        if provider_run.provider() == "claude-headless" {
            let recent: &str =
                recent.insert(update_claude_permission_recent(context_file, rendered));
            if claude_headless_bypass_selection_pending(context_file) {
                append_claude_headless_debug(
                    context_file,
                    "auto_confirm_enter",
                    "bypass_permissions",
                );
                self.app
                    .write_provider_pty_input_for_runtime(provider_run_id, b"\r")?;
                write_claude_headless_startup_wait_marker(context_file);
                clear_claude_permission_recent(context_file);
                return Ok(());
            }
            if claude_headless_workspace_trust_visible(recent) {
                let startup_waiting = claude_native_marker(context_file)
                    .as_deref()
                    .is_some_and(|value| value.starts_with("startup-wait:"));
                if !startup_waiting
                    && claude_headless_workspace_trust_interaction_id(context_file).is_none()
                {
                    if let Some(bridge) = native_interaction_bridge.clone() {
                        self.request_claude_workspace_trust(
                            session_id,
                            provider_run_id,
                            provider_run,
                            context_file,
                            bridge,
                            recent,
                        )?;
                    }
                }
                return Ok(());
            }
            if claude_headless_bypass_confirmation_visible(recent) {
                append_claude_headless_debug(context_file, "auto_confirm", "bypass_permissions");
                self.app
                    .write_provider_pty_input_for_runtime(provider_run_id, b"\x1b[B")?;
                write_claude_headless_bypass_selection_marker(context_file);
                clear_claude_permission_recent(context_file);
                return Ok(());
            }
        }
        if claude_native_marker(context_file)
            .as_deref()
            .is_some_and(|value| value.starts_with("permission:"))
        {
            clear_claude_permission_recent(context_file);
            return Ok(());
        }
        // MP-08 / MP-10 / MP-11: the tool/action can arrive in a PTY chunk
        // before the choices. Retain that context for the user's decision.
        let recent =
            recent.unwrap_or_else(|| update_claude_permission_recent(context_file, rendered));
        if !visible && !claude_rendered_permission_visible(&recent) {
            clear_claude_yolo_rendered_permission_confirmation(context_file);
            return Ok(());
        }
        // MP-08 / MP-10 / MP-11: the generated PermissionRequest hook owns
        // this decision. Its PTY frame can arrive before the hook event; starting
        // another interaction here steals the subject and denies the real tool.
        if provider_run
            .pty_env()
            .get("CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES")
            .is_some_and(|path| !path.is_empty())
        {
            clear_claude_permission_recent(context_file);
            return Ok(());
        }
        if take_matching_claude_hook_permission_tombstone(context_file, &recent) {
            clear_claude_permission_recent(context_file);
            return Ok(());
        }
        if provider_run.permission_level() == crate::provider::AgentPermissionLevel::Yolo {
            if claude_yolo_rendered_permission_confirmation_pending(context_file, &recent) {
                clear_claude_permission_recent(context_file);
                return Ok(());
            }
            append_claude_headless_debug(context_file, "auto_confirm", "yolo_permission");
            self.app
                .write_provider_pty_input_for_runtime(provider_run_id, b"\r")?;
            mark_claude_yolo_rendered_permission_confirmed(context_file, &recent);
            clear_claude_permission_recent(context_file);
            return Ok(());
        }
        let Some(bridge) = native_interaction_bridge else {
            return Ok(());
        };
        let Some(agent_id) = provider_run.agent_instance_id().map(str::to_string) else {
            return Ok(());
        };
        let interaction_id = format!(
            "claude-rendered-permission-{provider_run_id}-{}",
            timestamp_millis()
        );
        write_claude_native_marker(context_file, &format!("permission:{interaction_id}"));
        clear_claude_permission_recent(context_file);
        let origin = bridge.capture_turn_origin(session_id, &agent_id, provider_run_id);
        let interaction = RuntimeInteraction::new(
            interaction_id.clone(),
            agent_id,
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some(claude_permission_title(&Value::Null)),
            claude_rendered_permission_details(&recent),
            vec![
                RuntimeInteractionChoice::new(
                    "allow_once",
                    "Allow once",
                    "allow",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "deny",
                    "Deny",
                    "deny",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
            None,
            Some(300),
            Some("deny".to_string()),
        );
        let interaction = interaction.with_native_origin(origin);
        let session_id = session_id.to_string();
        let context_file = context_file.to_string();
        let output_ready = self.app.providers.output_ready_signal();
        let provider_run_id = provider_run_id.to_string();
        std::thread::spawn(move || {
            let input = match bridge.request_blocking(&session_id, interaction) {
                Ok(resolution)
                    if resolution.explicit_choice() == Some("allow_once")
                        || (resolution.status == "answered"
                            && resolution.reply.as_deref() == Some("allow")) =>
                {
                    b"\r".to_vec()
                }
                Ok(_) => vec![0x03],
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.provider_output",
                        "Claude rendered permission bridge failed",
                        serde_json::json!({
                            "session_id": session_id,
                            "interaction_id": interaction_id,
                            "error": error.to_string(),
                        }),
                    );
                    vec![0x03]
                }
            };
            write_claude_permission_input(&context_file, &interaction_id, &input);
            // MP-08 / MP-10 / MP-11: a reply can arrive after PTY output stops.
            // Publish readiness only after the existing mailbox write.
            output_ready.record(&provider_run_id);
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_permission_event(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        context_file: &str,
        provider_run: &RuntimeProviderRun,
        native_interaction_bridge: Option<std::sync::Arc<dyn ProviderNativeInteractionBridge>>,
        event: &Value,
    ) -> Result<(), DaemonError> {
        if !should_bridge_claude_permission(event) {
            return Ok(());
        }
        let Some(request_id) = event
            .get("hook_context_request_id")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        else {
            return Ok(());
        };
        if let Some(questions) = claude_questions(event) {
            let Some(bridge) = native_interaction_bridge else {
                write_claude_permission_passthrough(context_file, request_id);
                return Ok(());
            };
            self.ask_claude_questions(
                session_id,
                provider_run_id,
                agent_id,
                context_file,
                request_id,
                event,
                questions,
                bridge,
            );
            return Ok(());
        }
        if provider_run.permission_level() == crate::provider::AgentPermissionLevel::Yolo {
            write_claude_hook_permission_tombstone(context_file, event);
            clear_claude_permission_recent(context_file);
            write_claude_permission_response(
                context_file,
                request_id,
                true,
                "Allowed by Chariox yolo permission policy.",
            );
            return Ok(());
        }
        let Some(bridge) = native_interaction_bridge else {
            // No Chariox client can answer: release the waiting hook so Claude
            // asks in its own dialog instead of after the decision deadline.
            write_claude_permission_passthrough(context_file, request_id);
            return Ok(());
        };
        let interaction_id =
            crate::provider::claude_native_permission_interaction_id(provider_run_id, request_id);
        write_claude_native_marker(context_file, &format!("permission:{interaction_id}"));
        write_claude_hook_permission_tombstone(context_file, event);
        clear_claude_permission_recent(context_file);
        let interaction = RuntimeInteraction::new(
            interaction_id,
            agent_id.to_string(),
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some(claude_permission_title(event)),
            format_claude_permission_message(event),
            vec![
                RuntimeInteractionChoice::new(
                    "allow_once",
                    "Allow once",
                    "allow",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "deny",
                    "Deny",
                    "deny",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
            None,
            Some(crate::provider::CLAUDE_NATIVE_PERMISSION_TIMEOUT_SECS),
            Some("deny".to_string()),
        );
        let origin = event
            .get("native_prompt_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(
                |prompt_id| crate::session::NativeInteractionOrigin::Prompt {
                    provider_run_id: provider_run_id.into(),
                    prompt_id: prompt_id.into(),
                },
            );
        let interaction = interaction.with_native_origin(origin);
        let session_id = session_id.to_string();
        let context_file = context_file.to_string();
        let request_id = request_id.to_string();
        let closes_at = std::time::Instant::now()
            + std::time::Duration::from_secs(
                crate::provider::CLAUDE_NATIVE_PERMISSION_TIMEOUT_SECS,
            );
        std::thread::spawn(
            move || match bridge.request_blocking(&session_id, interaction) {
                Ok(resolution) => {
                    let allowed = resolution.explicit_choice() == Some("allow_once")
                        || (resolution.status == "answered"
                            && resolution.reply.as_deref() == Some("allow"));
                    if !allowed && claude_card_withdrawn(&resolution, closes_at) {
                        write_claude_permission_interrupt(
                            &context_file,
                            &request_id,
                            "The turn was stopped in Chariox.",
                        );
                        return;
                    }
                    write_claude_permission_response(
                        &context_file,
                        &request_id,
                        allowed,
                        if allowed {
                            "Approved through Chariox."
                        } else if resolution.is_timed_out() {
                            "Timed out waiting for Chariox approval."
                        } else if resolution.explicit_choice().is_some() {
                            "Denied through Chariox."
                        } else {
                            "Approval card closed without an answer."
                        },
                    );
                }
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.provider_output",
                        "Claude native permission bridge failed",
                        serde_json::json!({
                            "session_id": session_id,
                            "request_id": request_id,
                            "error": error.to_string(),
                        }),
                    );
                    write_claude_permission_response(
                        &context_file,
                        &request_id,
                        false,
                        "Chariox permission bridge failed.",
                    );
                }
            },
        );
        Ok(())
    }

    /// Shows each of Claude's questions as a card, one after the other, and
    /// answers the waiting hook with what the person chose. A question nobody
    /// answers denies the call, so the turn never waits on a menu no one sees.
    #[allow(clippy::too_many_arguments)]
    fn ask_claude_questions(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        context_file: &str,
        request_id: &str,
        event: &Value,
        questions: Vec<question::ClaudeQuestion>,
        bridge: std::sync::Arc<dyn ProviderNativeInteractionBridge>,
    ) {
        let origin = event
            .get("native_prompt_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(
                |prompt_id| crate::session::NativeInteractionOrigin::Prompt {
                    provider_run_id: provider_run_id.into(),
                    prompt_id: prompt_id.into(),
                },
            );
        let session_id = session_id.to_string();
        let provider_run_id = provider_run_id.to_string();
        let agent_id = agent_id.to_string();
        let context_file = context_file.to_string();
        let request_id = request_id.to_string();
        let event = event.clone();
        std::thread::spawn(move || {
            let mut answers = Vec::with_capacity(questions.len());
            for (index, question) in questions.iter().enumerate() {
                let outcome = ask_claude_question(
                    bridge.as_ref(),
                    &session_id,
                    &format!("claude-native-question-{provider_run_id}-{request_id}-{index}"),
                    &agent_id,
                    origin.clone(),
                    question,
                );
                match outcome {
                    Ok(QuestionOutcome::Answered(answer)) => {
                        answers.push((question.question.clone(), answer));
                    }
                    Ok(QuestionOutcome::Withdrawn) => {
                        write_claude_permission_interrupt(
                            &context_file,
                            &request_id,
                            "The turn was stopped in Chariox.",
                        );
                        return;
                    }
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "daemon.provider_output",
                            "Claude question bridge failed",
                            serde_json::json!({
                                "session_id": session_id,
                                "request_id": request_id,
                                "error": error.to_string(),
                            }),
                        );
                        write_claude_permission_response(
                            &context_file,
                            &request_id,
                            false,
                            "Chariox could not ask the question.",
                        );
                        return;
                    }
                }
            }
            write_claude_question_answers(
                &context_file,
                &request_id,
                claude_question_updated_input(&event, &answers),
            );
        });
    }

    /// The live row a transcript block replaces when the reader no longer
    /// knows it: a kernel restart empties the reader, while history keeps the
    /// row streamed for the prompt, still the terminal's plain text. Only a row
    /// still waiting for its block is taken (a replaced one keeps its key but
    /// is finished), the prompt's newest, and only when the block continues it.
    fn live_row_streamed_before_a_restart(
        &self,
        session_id: &str,
        provider_run: &RuntimeProviderRun,
        prompt_id: Option<&str>,
        text: &str,
    ) -> Option<String> {
        let context_file = provider_run
            .pty_env()
            .get("CHARIOX_CLAUDE_NATIVE_CONTEXT")?;
        let merge_key = awaiting_rows::newest_waiting(
            context_file,
            &format!(
                "claude-transcript:{}:assistant:live-{}-",
                provider_run.id(),
                prompt_id?
            ),
        )?;
        let row = self
            .app
            .operational_history_store()
            .latest_transcript_by_merge_key_prefix(
                session_id,
                provider_run.agent_instance_id()?,
                &merge_key,
            )
            .ok()??
            .to_session_history_entry()?;
        (row.merge_key.as_deref() == Some(merge_key.as_str())
            && live_reply::drawn_from(&row.text, text))
        .then_some(merge_key)
    }

    /// The prompt's newest live row that still waits for its transcript block, with the text history holds for it.
    fn unfinished_live_row(
        &self,
        session_id: &str,
        provider_run: &RuntimeProviderRun,
        prompt_id: &str,
    ) -> Option<live_reply::Unfinished> {
        let context_file = provider_run
            .pty_env()
            .get("CHARIOX_CLAUDE_NATIVE_CONTEXT")?;
        let run_prefix = format!("claude-transcript:{}:", provider_run.id());
        let merge_key = awaiting_rows::newest_waiting(
            context_file,
            &format!("{run_prefix}assistant:live-{prompt_id}-"),
        )?;
        let row = self
            .app
            .operational_history_store()
            .latest_transcript_by_merge_key_prefix(
                session_id,
                provider_run.agent_instance_id()?,
                &merge_key,
            )
            .ok()??
            .to_session_history_entry()?;
        (row.merge_key.as_deref() == Some(merge_key.as_str())).then(|| live_reply::Unfinished {
            merge_key_suffix: merge_key[run_prefix.len()..].to_string(),
            text: row.text,
        })
    }

    /// Reads the terminal output of a headless run for the reply Claude is
    /// writing, and sends what is new as it appears (see `live_reply`).
    pub fn stream_reply(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        provider_run: &RuntimeProviderRun,
        terminal_bytes: &[u8],
    ) -> Result<(), DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(());
        };
        let prompt = self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .filter(|prompt| prompt.status() != crate::session::PromptStatus::Cancelling);
        // What a stopped turn writes next belongs to no turn.
        let reading = prompt.as_ref().filter(|prompt| {
            provider_run
                .pty_env()
                .get("CHARIOX_CLAUDE_NATIVE_CONTEXT")
                .is_none_or(|context_file| !claude_turn_fenced(context_file, prompt.id()))
        });
        // A reader that starts afresh may be the one that replaced a reader lost in the middle of a block: the row
        // that block began stays in history, still waiting for its transcript text, and the block drawn again
        // goes on in it.
        let unfinished = reading
            .filter(|_| live_reply::is_fresh(provider_run_id))
            .and_then(|prompt| self.unfinished_live_row(session_id, provider_run, prompt.id()));
        let deltas = live_reply::read_terminal(
            provider_run_id,
            reading.map(|prompt| prompt.id()),
            terminal_bytes,
            unfinished,
            provider_run
                .pty_env()
                .get("CHARIOX_CLAUDE_NATIVE_CONTEXT")
                .map(String::as_str),
        );
        if deltas.is_empty() {
            return Ok(());
        }
        let recipients = self.app.attachments.list_session_attachment_ids(session_id);
        let fanout = ProviderOutputFanout::new(self.app);
        for delta in deltas {
            let merge_key = format!(
                "claude-transcript:{provider_run_id}:{}",
                delta.merge_key_suffix
            );
            if let Some(context_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT")
            {
                awaiting_rows::note_streaming(context_file, &merge_key);
            }
            fanout.fan_out_live_reply(
                session_id,
                provider_run_id,
                merge_key,
                recipients.clone(),
                &delta.text,
                &delta.text_so_far,
            );
        }
        Ok(())
    }

    /// One injection attempt for a prompt dispatch. Claude-headless confirms
    /// injection asynchronously through the context-file marker, so the caller
    /// retries `AwaitingInjection` outcomes off the app lock instead of this
    /// method sleeping while the whole daemon is blocked.
    pub fn process_prompt_dispatch_attempt(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        provider_run: &RuntimeProviderRun,
        dispatch: &KernelPromptDispatch,
        context_handoff: &dyn Fn(usize) -> String,
    ) -> Result<ClaudeNativeDispatchAttempt, DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id().map(str::to_string) else {
            return Ok(ClaudeNativeDispatchAttempt::Completed);
        };
        let Some(context_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_CONTEXT") else {
            return Ok(ClaudeNativeDispatchAttempt::Completed);
        };
        if let Some(message) = claude_workspace_trust_failure(context_file) {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: provider_run_id.to_string(),
                operation: "submit Claude headless prompt",
                message: message.to_string(),
            });
        }
        if provider_run.provider() == "claude-headless" && provider_run.pty_target().is_some() {
            if let Some(exit) = crate::app::ProviderLaunchProcessRuntime::new(self.app)
                .poll_exit(provider_run_id)?
            {
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: provider_run_id.to_string(),
                    operation: "submit Claude headless prompt",
                    message: crate::provider::provider_exit_before_delivery_message(
                        &exit.termination_at(unix_epoch_ms()),
                        exit.terminal_diagnostic.as_deref(),
                    ),
                });
            }
        }
        if let Some(resolution) =
            self.process_pending_claude_workspace_trust(provider_run_id, context_file)?
        {
            if resolution != ClaudeWorkspaceTrustResolution::Approved {
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: provider_run_id.to_string(),
                    operation: "submit Claude headless prompt",
                    message: claude_workspace_trust_failure(context_file)
                        .unwrap_or(CLAUDE_WORKSPACE_TRUST_DENIED)
                        .to_string(),
                });
            }
        }
        let prompt = ClaudeNativePromptInjection {
            id: &dispatch.prompt_id,
            origin_prompt_id: dispatch
                .target_active_prompt_id
                .as_deref()
                .unwrap_or(&dispatch.prompt_id),
            prompt: &dispatch.prompt,
            hidden_system_context: &dispatch.hidden_system_context,
            attachments: &dispatch.attachments,
            context_handoff,
        };
        self.inject_prompt(
            session_id,
            provider_run_id,
            &agent_id,
            context_file,
            provider_run,
            &prompt,
        )?;
        {
            if let Some(events_file) = provider_run.pty_env().get("CHARIOX_CLAUDE_NATIVE_EVENTS") {
                // Workflow dispatch does not have a terminal client polling
                // provider output. Observe the exact UserPromptSubmit hook
                // here as well so successful headless injection does not rely
                // on an unrelated output-pump request. Leave the event file
                // intact for the normal bridge to drain transcript and Stop.
                acknowledge_claude_headless_dispatch_from_hook_events(
                    context_file,
                    events_file,
                    prompt.id,
                    provider_run
                        .pty_env()
                        .get("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS")
                        .is_some_and(|v| v == "1"),
                );
                // A busy Claude run can consume steering as an
                // AskUserQuestion answer and record the submitted text only
                // as a queue enqueue. The normal output pump recognizes that
                // transcript record, but prompt dispatch must not depend on a
                // concurrent poll while it is waiting for delivery. Drain the
                // referenced transcript here as well; the shared cursor keeps
                // the later output-pump pass idempotent.
                let mut transcript_paths = known_claude_transcript_paths(context_file)
                    .into_iter()
                    .collect::<std::collections::BTreeSet<_>>();
                transcript_paths.extend(claude_transcript_paths_from_hook_events(events_file));
                for transcript_path in transcript_paths {
                    self.drain_claude_transcript(
                        session_id,
                        provider_run_id,
                        context_file,
                        &transcript_path,
                    )?;
                }
            }
        }
        // PTY writes do not establish delivery. Both native and headless
        // Claude acknowledge the exact managed prompt through UserPromptSubmit.
        let marker = claude_native_marker(context_file);
        let completed_marker = format!("accepted:{}", prompt.id);
        if marker.as_deref() == Some(completed_marker.as_str()) {
            self.consume_accepted_failed_request_context(session_id, &agent_id, context_file)?;
            return Ok(ClaudeNativeDispatchAttempt::Completed);
        }
        // Claude holding a steer in its queue is its receipt: it answers it in the running turn,
        // so the steer must not wait for that turn to end.
        if prompt.steers_a_running_turn()
            && claude_headless_prompt_queued_behind_running_turn(provider_run, prompt.id)
        {
            return Ok(ClaudeNativeDispatchAttempt::Completed);
        }
        Ok(ClaudeNativeDispatchAttempt::AwaitingInjection)
    }

    pub(super) fn mark_cancellation_notice_turn_delivered(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) {
        if self
            .app
            .agents
            .get_agent(agent_id)
            .ok()
            .is_some_and(|agent| agent.remote_execution().is_some())
        {
            return;
        }
        if self
            .app
            .durable_state
            .has_undelivered_cancellation_notice_turn(session_id, agent_id, prompt_id)
            .unwrap_or(false)
        {
            let _ = self.app.durable_state.agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::MarkCancellationNoticeTurnDelivered {
                    room: session_id.to_string(),
                    agent: agent_id.to_string(),
                    prompt: prompt_id.to_string(),
                },
            );
        }
    }

    fn clear_unsent_cancellation_notices_if_omitted(
        &mut self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        context: &str,
    ) -> Result<(), DaemonError> {
        let key = (
            session_id.to_string(),
            agent_id.to_string(),
            prompt_id.to_string(),
        );
        if crate::provider::claude_hidden_context_carries_owner_cancellations(context) {
            self.app.omitted_cancellation_notice_turns.remove(&key);
            return Ok(());
        }
        let has_tracking = match self
            .app
            .durable_state
            .has_cancellation_notice_turn(session_id, agent_id, prompt_id)
        {
            Ok(has) => has,
            Err(error) => {
                // Fail closed in memory so a transient lookup error cannot leave a stale
                // `delivered=1` row confirming omitted cancellation details.
                self.app.omitted_cancellation_notice_turns.insert(key);
                return Err(error);
            }
        };
        if !has_tracking {
            // Ordinary turn with no cancellation notices: do not allocate an in-memory fence.
            self.app.omitted_cancellation_notice_turns.remove(&key);
            return Ok(());
        }
        // Fail closed in memory before DELETE; once SQLite confirms deletion, remove the fence
        // because no row remains for a later `delivered=1` update to match.
        self.app
            .omitted_cancellation_notice_turns
            .insert(key.clone());
        self.app.durable_state.agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::ClearCancellationNoticeTurn {
                room: session_id.to_string(),
                agent: agent_id.to_string(),
                prompt: prompt_id.to_string(),
            },
        )?;
        self.app.omitted_cancellation_notice_turns.remove(&key);
        Ok(())
    }

    fn consume_accepted_failed_request_context(
        &mut self,
        session_id: &str,
        agent_id: &str,
        context_file: &str,
    ) -> Result<(), DaemonError> {
        let Some(marker) = claude_native_marker(context_file) else {
            return Ok(());
        };
        let Some(prompt_id) = marker.strip_prefix("accepted:") else {
            return Ok(());
        };
        if self
            .app
            .agents
            .get_agent(agent_id)
            .map(|agent| agent.failed_requests().is_empty())
            .unwrap_or(true)
        {
            return Ok(());
        }
        // Ignore late acknowledgements for cancelled or superseded turns.
        if self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .is_some_and(|active| active.id() == prompt_id)
        {
            self.app.agents.consume_failed_requests_durably(
                &self.app.durable_state_store(),
                agent_id,
                prompt_id,
            )?;
        }
        Ok(())
    }

    pub fn inject_pending_prompt(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        context_file: &str,
        provider_run: &RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let Some(prompt) = self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .filter(|prompt| prompt.status() != crate::session::PromptStatus::Cancelling)
        else {
            return Ok(());
        };
        let injected_prompt_id = claude_native_marker(context_file);
        let injected_prompt_id = injected_prompt_id
            .as_deref()
            .and_then(claude_native_dispatch_prompt_id);
        if provider_run.provider() == "claude"
            && provider_run.client_interface()
                == crate::provider::ProviderClientInterface::NativeTui
            && injected_prompt_id != Some(prompt.id())
        {
            // Native hidden context is prepared by the dispatcher. An output
            // poll may retry that injection, but must not start it without the
            // handoff or overwrite a user's native composer.
            return Ok(());
        }
        if injected_prompt_id.is_some_and(|dispatch_prompt_id| dispatch_prompt_id != prompt.id()) {
            // The output pump also revisits pending injection. Do not let it
            // overwrite a concurrent steering dispatch, whose injection id is
            // intentionally different from the active turn's prompt id.
            return Ok(());
        }
        let hidden_system_context = self.app.agents.delivered_hidden_context(
            &self.app.durable_state,
            agent_id,
            prompt.hidden_system_context(),
        )?;
        let prompt = ClaudeNativePromptInjection {
            id: prompt.id(),
            origin_prompt_id: prompt.id(),
            prompt: prompt.text_for_provider(),
            hidden_system_context: &hidden_system_context,
            attachments: prompt.attachments(),
            context_handoff: &|_| String::new(),
        };
        self.inject_prompt(
            session_id,
            provider_run_id,
            agent_id,
            context_file,
            provider_run,
            &prompt,
        )
    }

    pub fn inject_prompt(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        context_file: &str,
        provider_run: &RuntimeProviderRun,
        prompt: &ClaudeNativePromptInjection<'_>,
    ) -> Result<(), DaemonError> {
        // MP-08 / MP-10: a phase transition must carry its own readiness hint.
        // Preserve the existing prompt path, PTY input and permission decisions.
        let result = self.inject_prompt_once(
            session_id,
            provider_run_id,
            agent_id,
            context_file,
            provider_run,
            prompt,
        );
        if result.is_ok() {
            if let Some(delay) = readiness::next_prompt_revisit_delay_ms(
                context_file,
                prompt.id,
                provider_run,
                unix_epoch_ms(),
            ) {
                self.app
                    .providers
                    .output_ready_signal()
                    .record_after(provider_run_id, delay);
            }
        }
        result
    }

    fn inject_prompt_once(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        context_file: &str,
        provider_run: &RuntimeProviderRun,
        prompt: &ClaudeNativePromptInjection<'_>,
    ) -> Result<(), DaemonError> {
        let mut marker = claude_native_marker(context_file);
        if marker.as_deref().is_some_and(|value| {
            value.starts_with("permission:")
                || claude_headless_workspace_trust_interaction_marker(value)
        }) {
            return Ok(());
        }
        release_claude_cancelled_turn(context_file, prompt.id);
        fs::write(
            format!("{context_file}.approval-origin"),
            prompt.origin_prompt_id,
        )
        .map_err(|error| DaemonError::LocalTransport {
            operation: "claude_approval_origin",
            message: error.to_string(),
        })?;
        let force_post_stop_ready = provider_run.provider() == "claude-headless"
            && marker
                .as_deref()
                .is_some_and(|value| value == format!("post-stop-ready:{}", prompt.id));
        if force_post_stop_ready {
            crate::logging::debug_with_fields(
                "daemon.claude_headless",
                "forcing post-stop queued prompt injection",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_id": prompt.id,
                }),
            );
            write_claude_native_marker(context_file, "");
            marker = None;
        }
        // A prior injection wrote the visible text and marked `submit-wait`;
        // submit the Enter keystroke once the PTY-settle delay has elapsed.
        // The wait itself happens off the app lock: the async dispatch retry
        // loop (and the output pump for `process`) revisit this until the
        // delay passes, so the daemon is never blocked mid-injection.
        match submit_wait_state(marker.as_deref(), prompt.id, unix_epoch_ms()) {
            SubmitWaitState::Waiting => {
                append_claude_headless_debug(context_file, "submit_wait", prompt.id);
                return Ok(());
            }
            SubmitWaitState::ReadyToSubmit => {
                append_claude_headless_debug(context_file, "submit_enter", prompt.id);
                self.app
                    .write_provider_pty_input_for_runtime(provider_run_id, b"\r")?;
                write_claude_native_marker(context_file, &format!("injected:{}", prompt.id));
                {
                    let retry = read_claude_headless_submit_retry(context_file);
                    let count = if retry.prompt_id == prompt.id {
                        retry.count
                    } else {
                        0
                    };
                    let visible_prompt =
                        if retry.prompt_id == prompt.id && !retry.visible_prompt.is_empty() {
                            retry.visible_prompt
                        } else {
                            claude_headless_prompt_input(prompt, context_file)
                        };
                    write_claude_headless_submit_retry(
                        context_file,
                        prompt.id,
                        count,
                        unix_epoch_ms(),
                        &visible_prompt,
                    );
                }
                return Ok(());
            }
            SubmitWaitState::NotSubmitWait => {}
        }
        let prompt_typed_for_headless = provider_run.provider() == "claude-headless"
            && marker.as_deref() == Some(&format!("typed:{}", prompt.id));
        if provider_run.provider() == "claude-headless"
            && claude_headless_bypass_selection_pending(context_file)
        {
            append_claude_headless_debug(context_file, "bypass_selection_wait", prompt.id);
            return Ok(());
        }
        if let Some(started_at_ms) = marker
            .as_deref()
            .and_then(|value| value.strip_prefix("startup-wait:"))
            .and_then(|value| value.parse::<u64>().ok())
        {
            if unix_epoch_ms().saturating_sub(started_at_ms) < CLAUDE_STARTUP_SETTLE_MS {
                append_claude_headless_debug(context_file, "startup_wait", prompt.id);
                return Ok(());
            }
            write_claude_native_marker(context_file, "");
            marker = None;
        }
        if provider_run.provider() == "claude-headless"
            && marker.is_none()
            && unix_epoch_ms().saturating_sub(provider_run.started_at_ms())
                < CLAUDE_INITIAL_COMPOSER_WAIT_MS
        {
            append_claude_headless_debug(context_file, "inject_wait", prompt.id);
            return Ok(());
        }
        if provider_run.provider() == "claude-headless" {
            let recent = claude_permission_recent_file(context_file)
                .and_then(|path| fs::read_to_string(path).ok())
                .unwrap_or_default();
            if claude_headless_workspace_trust_visible(&recent) {
                append_claude_headless_debug(
                    context_file,
                    "startup_wait_interaction",
                    "workspace_trust",
                );
                return Ok(());
            }
            if claude_headless_bypass_confirmation_visible(&recent) {
                append_claude_headless_debug(
                    context_file,
                    "inject_auto_confirm",
                    "bypass_permissions",
                );
                self.app
                    .write_provider_pty_input_for_runtime(provider_run_id, b"\x1b[B")?;
                write_claude_headless_bypass_selection_marker(context_file);
                clear_claude_permission_recent(context_file);
                return Ok(());
            }
            if !force_post_stop_ready
                && !prompt_typed_for_headless
                && !claude_headless_composer_visible(&recent)
                && unix_epoch_ms().saturating_sub(provider_run.started_at_ms())
                    < CLAUDE_INITIAL_COMPOSER_WAIT_MS
            {
                append_claude_headless_debug(context_file, "inject_wait_composer", prompt.id);
                return Ok(());
            }
        }
        if marker.as_deref() == Some(&format!("typed:{}", prompt.id)) {
            append_claude_headless_debug(context_file, "inject_enter", prompt.id);
            self.app
                .write_provider_pty_input_for_runtime(provider_run_id, b"\r")?;
            write_claude_native_marker(context_file, &format!("injected:{}", prompt.id));
            {
                let visible_prompt = claude_headless_prompt_input(prompt, context_file);
                write_claude_headless_submit_retry(
                    context_file,
                    prompt.id,
                    0,
                    unix_epoch_ms(),
                    &visible_prompt,
                );
            }
            return Ok(());
        }
        if marker.as_deref() == Some(&format!("injected:{}", prompt.id)) {
            let retry = read_claude_headless_submit_retry(context_file);
            let now = unix_epoch_ms();
            let recent = claude_permission_recent_file(context_file)
                .and_then(|path| fs::read_to_string(path).ok())
                .unwrap_or_default();
            let queued_in_claude = retry.prompt_id == prompt.id && retry.queued_in_claude;
            let count = if retry.prompt_id == prompt.id {
                retry.count
            } else {
                0
            };
            let last_attempt_ms = if retry.prompt_id == prompt.id {
                retry.last_attempt_ms
            } else {
                0
            };
            let visible_prompt = if retry.prompt_id == prompt.id && !retry.visible_prompt.is_empty()
            {
                retry.visible_prompt.clone()
            } else {
                claude_headless_prompt_input(prompt, context_file)
            };
            if !queued_in_claude
                && count < CLAUDE_HEADLESS_SUBMIT_RETRY_LIMIT
                && now.saturating_sub(last_attempt_ms) >= CLAUDE_HEADLESS_RETRY_MS
                && claude_headless_prompt_waiting_in_composer(&recent, &visible_prompt)
            {
                append_claude_headless_debug(
                    context_file,
                    "inject_enter_retry",
                    &format!("{}:{}", prompt.id, count + 1),
                );
                self.app
                    .write_provider_pty_input_for_runtime(provider_run_id, b"\r")?;
                write_claude_headless_submit_retry(
                    context_file,
                    prompt.id,
                    count + 1,
                    now,
                    &visible_prompt,
                );
            } else if !queued_in_claude
                && !prompt.steers_a_running_turn()
                && count < CLAUDE_HEADLESS_SUBMIT_RETRY_LIMIT
                && now.saturating_sub(last_attempt_ms) >= CLAUDE_HEADLESS_RETRY_MS
                && claude_headless_composer_visible(&recent)
            {
                // Claude can drop both the pasted text and Enter while its
                // cold-start composer is still taking ownership of the PTY.
                // UserPromptSubmit changes the marker to `accepted` before
                // this grace period expires on successful submissions, so an
                // idle composer with no acknowledgement is safe to retype.
                // A busy Claude shows the same composer while it writes a
                // steer to its queue, so a steer is never typed again.
                let input = visible_prompt;
                append_claude_headless_debug(
                    context_file,
                    "inject_prompt_retry",
                    &format!("{}:{}", prompt.id, count + 1),
                );
                self.app
                    .write_provider_pty_input_for_runtime(provider_run_id, input.as_bytes())?;
                write_claude_headless_submit_retry(context_file, prompt.id, count + 1, now, &input);
                write_claude_native_marker(
                    context_file,
                    &format!("submit-wait:{}:{}", prompt.id, now),
                );
            }
            return Ok(());
        }
        if marker
            .as_deref()
            .is_some_and(|value| value.ends_with(prompt.id))
        {
            return Ok(());
        }
        let prepared = self.prepare_managed_base_context(session_id, provider_run, prompt)?;
        let mandatory_base = self.scrub_context(session_id, prepared.mandatory_base())?;
        let path_only = prepared
            .path_only_context(context_file, &|text| self.scrub_context(session_id, text))?;
        let hidden_context = crate::provider::fit_claude_native_hidden_context(
            provider_run_id,
            join_claude_context([mandatory_base.clone(), path_only]),
        )
        .map_err(|error| {
            if matches!(
                &error,
                DaemonError::ProviderProtocol {
                    operation: "claude_hidden_context_size",
                    ..
                }
            ) && !(prompt.context_handoff)(usize::MAX).is_empty()
            {
                crate::provider::switch_turn::too_large(
                    "the required instructions and attachments together with the handoff brief",
                )
            } else {
                error
            }
        })?;
        // MP-08 / MP-10 / MP-11: native PTY runs use the same validated
        // skill adapter as structured runs. Only its visible /name enters the
        // PTY; instruction bodies remain in UserPromptSubmit additionalContext.
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            claude_typed_prompt(prompt, context_file),
            hidden_context,
            prompt.attachments.to_vec(),
            crate::prompt_assembly::PromptManifest::default(),
        )
        .with_steering(prompt.id != prompt.origin_prompt_id);
        let (envelope, handoff) = self.app.providers.prepare_switch_skill_prompt(
            provider_run,
            prompt.id,
            prompt.origin_prompt_id,
            envelope,
            true,
            &|room| Ok((prompt.context_handoff)(room)),
        )?;
        let visible = envelope.visible_user_prompt;
        let skill_context = envelope
            .skill_delivery
            .as_ref()
            .map(|delivery| delivery.hidden_context.clone())
            .unwrap_or_default();
        let (handoff_text, handoff_room) = handoff.map_or((String::new(), None), |handoff| {
            (handoff.text, Some(handoff.room))
        });
        let mandatory = join_claude_context([mandatory_base, skill_context.clone(), handoff_text]);
        let hidden_context =
            prepared.finish(provider_run_id, mandatory, context_file, &|text| {
                self.scrub_context(session_id, text)
            })?;
        if provider_run
            .pty_env()
            .get("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS")
            .is_some_and(|v| v == "1")
        {
            // Preserve full scheduled inputs before rendering, and before any PTY submission.
            // The hook re-protects these inputs under the current Room barrier.
            hidden_context::stage_managed_inputs(
                context_file,
                prompt,
                &skill_context,
                handoff_room,
            )?;
        } else if let Some(agent_id) = provider_run.agent_instance_id() {
            self.clear_unsent_cancellation_notices_if_omitted(
                session_id,
                agent_id,
                prompt.id,
                &hidden_context,
            )?;
        }
        fs::write(context_file, hidden_context).map_err(|error| DaemonError::ProviderProtocol {
            provider_run_id: provider_run_id.to_string(),
            operation: "claude_hidden_context_write",
            message: error.to_string(),
        })?;
        if let Some(before) = self.before_prompt_write {
            before()?;
        }
        if !visible.is_empty() {
            let input = if provider_run.provider() == "claude-headless" {
                normalize_claude_visible_prompt_for_headless(&visible)
            } else {
                visible.clone()
            };
            append_claude_headless_debug(context_file, "inject_prompt", &input);
            self.app
                .write_provider_pty_input_for_runtime(provider_run_id, input.as_bytes())?;
            let written_at_ms = unix_epoch_ms();
            write_claude_headless_submit_retry(context_file, prompt.id, 0, written_at_ms, &input);
            // Defer the Enter keystroke: mark `submit-wait` with the write
            // time so a later pass (off the app lock) submits it once the PTY
            // has had CLAUDE_SUBMIT_DELAY_MS to register the pasted text.
            write_claude_native_marker(
                context_file,
                &format!("submit-wait:{}:{written_at_ms}", prompt.id),
            );
        } else {
            append_claude_headless_debug(context_file, "inject_empty", prompt.id);
            write_claude_native_marker(context_file, &format!("injected:{}", prompt.id));
        }
        Ok(())
    }

    pub fn process_pending_claude_workspace_trust(
        &mut self,
        provider_run_id: &str,
        context_file: &str,
    ) -> Result<Option<ClaudeWorkspaceTrustResolution>, DaemonError> {
        let Some(interaction_id) = claude_headless_workspace_trust_interaction_id(context_file)
        else {
            return Ok(None);
        };
        if interaction_id.starts_with("select-yes:") {
            let Some(selected_at_ms) = claude_workspace_trust_selection_started_at(context_file)
            else {
                write_claude_native_marker(
                    context_file,
                    &format!("{CLAUDE_WORKSPACE_TRUST_SELECTION_FAILED_PREFIX}{interaction_id}",),
                );
                return Err(DaemonError::LocalTransport {
                    operation: "approve Claude workspace trust",
                    message: "Claude workspace trust selection state is invalid; retry the launch."
                        .into(),
                });
            };
            if unix_epoch_ms().saturating_sub(selected_at_ms) < CLAUDE_SUBMIT_DELAY_MS {
                return Ok(None);
            }
            self.app
                .write_provider_pty_input_for_runtime(provider_run_id, b"\r")?;
            write_claude_headless_startup_wait_marker(context_file);
            clear_claude_permission_recent(context_file);
            return Ok(Some(ClaudeWorkspaceTrustResolution::Approved));
        }
        let Some(input) = take_claude_permission_inputs(context_file)
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        // An empty startup mailbox reply means the human approved but the
        // latest provider frame had no safely selectable affirmative row.
        if input.is_empty() {
            self.app
                .write_provider_pty_input_for_runtime(provider_run_id, &[0x03])?;
            write_claude_native_marker(
                context_file,
                &format!("{CLAUDE_WORKSPACE_TRUST_SELECTION_FAILED_PREFIX}{interaction_id}"),
            );
            clear_claude_permission_recent(context_file);
            return Ok(Some(ClaudeWorkspaceTrustResolution::SelectionFailed));
        }
        self.app
            .write_provider_pty_input_for_runtime(provider_run_id, &input)?;
        if input == b"\x1b[B" || input == b"\x1b[A" {
            // Like prompt submission, let the provider register the selection
            // before Enter, between short app-lock holds.
            write_claude_workspace_trust_selection_marker(context_file, &interaction_id);
            self.app
                .providers
                .output_ready_signal()
                .record_after(provider_run_id, CLAUDE_SUBMIT_DELAY_MS);
            clear_claude_permission_recent(context_file);
            Ok(None)
        } else if input == b"\r" {
            write_claude_headless_startup_wait_marker(context_file);
            clear_claude_permission_recent(context_file);
            Ok(Some(ClaudeWorkspaceTrustResolution::Approved))
        } else if take_claude_workspace_trust_timed_out(context_file, &interaction_id) {
            write_claude_headless_workspace_trust_timed_out_marker(context_file, &interaction_id);
            clear_claude_permission_recent(context_file);
            Ok(Some(ClaudeWorkspaceTrustResolution::TimedOut))
        } else {
            write_claude_headless_workspace_trust_denied_marker(context_file, &interaction_id);
            clear_claude_permission_recent(context_file);
            Ok(Some(ClaudeWorkspaceTrustResolution::Denied))
        }
    }

    pub fn request_claude_workspace_trust(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        provider_run: &RuntimeProviderRun,
        context_file: &str,
        bridge: std::sync::Arc<dyn ProviderNativeInteractionBridge>,
        rendered: &str,
    ) -> Result<(), DaemonError> {
        // PTY output can split the header from its choices. Wait for a
        // recognized selector instead of guessing or failing on a partial frame.
        let Some(_) = claude_workspace_trust_approval_input(rendered) else {
            return Ok(());
        };
        let Some(agent_id) = provider_run.agent_instance_id().map(str::to_string) else {
            return Ok(());
        };
        let interaction_id = format!(
            "claude-workspace-review-{provider_run_id}-{}",
            timestamp_millis()
        );
        write_claude_headless_workspace_trust_interaction_marker(context_file, &interaction_id);
        // Keep accumulating the displayed frame while the interaction is open.
        // Its selected row may arrive in a later PTY drain.
        let interaction = RuntimeInteraction::new(
            interaction_id.clone(),
            agent_id,
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some("Trust this Claude Code workspace?".to_string()),
            format!(
                "{}\nThe queued task will not be sent until you approve it.",
                workspace_trust::displayed_workspace(rendered).unwrap_or(rendered),
            ),
            vec![
                RuntimeInteractionChoice::new(
                    "allow_once",
                    "Trust workspace",
                    "allow",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "deny",
                    "Deny",
                    "deny",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
            None,
            Some(300),
            Some("deny".to_string()),
        );
        let interaction = interaction.with_native_origin(Some(
            crate::session::NativeInteractionOrigin::ProviderStartup {
                provider_run_id: provider_run_id.into(),
            },
        ));
        let session_id = session_id.to_string();
        let context_file = context_file.to_string();
        let output_ready = self.app.providers.output_ready_signal();
        let provider_run_id = provider_run_id.to_string();
        let closes_at = std::time::Instant::now() + std::time::Duration::from_secs(300);
        std::thread::spawn(move || {
            let resolution = bridge.request_blocking(&session_id, interaction);
            finish_claude_workspace_trust_resolution(
                &session_id,
                &provider_run_id,
                &context_file,
                &interaction_id,
                &output_ready,
                resolution,
                closes_at,
            );
        });
        Ok(())
    }
}

pub fn finish_claude_workspace_trust_resolution(
    session_id: &str,
    provider_run_id: &str,
    context_file: &str,
    interaction_id: &str,
    output_ready: &crate::provider::output_ready::ProviderOutputReadySignal,
    resolution: Result<crate::provider::ProviderNativeInteractionResolution, DaemonError>,
    _closes_at: std::time::Instant,
) {
    let input = match resolution {
        Ok(resolution)
            if resolution.explicit_choice() == Some("allow_once")
                || (resolution.status == "answered"
                    && resolution.reply.as_deref() == Some("allow")) =>
        {
            claude_permission_recent_file(context_file)
                .and_then(|path| fs::read_to_string(path).ok())
                .and_then(|text| {
                    claude_workspace_trust_approval_input(&text).map(|input| input.to_vec())
                })
                .unwrap_or_default()
        }
        // A withdrawn card (turn stop, agent/session end, or kernel shutdown) is not a user
        // denial: leave the turn alone so shutdown/restart recovery owns it. An admission refusal
        // or genuine timeout (`withdrawn == false` outside shutdown) must still send Ctrl+C so
        // Claude never hangs on an unanswered dialog.
        Ok(resolution)
            if resolution.withdrawn
                || (crate::shutdown::in_progress()
                    && resolution.status == "timed_out"
                    && resolution.choice_id.is_none()
                    && resolution.reply.is_none()) =>
        {
            return;
        }
        Ok(resolution) if resolution.status == "answered" => vec![0x03],
        Ok(_) => {
            mark_claude_workspace_trust_timed_out(context_file, interaction_id);
            vec![0x03]
        }
        Err(_) if crate::shutdown::in_progress() => {
            return;
        }
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.provider_output",
                "Claude workspace trust interaction failed",
                serde_json::json!({
                    "session_id": session_id,
                    "interaction_id": interaction_id,
                    "error": error.to_string(),
                }),
            );
            mark_claude_workspace_trust_timed_out(context_file, interaction_id);
            vec![0x03]
        }
    };
    write_claude_permission_input(context_file, interaction_id, &input);
    // MP-08 / MP-10 / MP-11: a reply can arrive after PTY output stops.
    // Publish readiness only after the existing mailbox write.
    output_ready.record(provider_run_id);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitWaitState {
    NotSubmitWait,
    Waiting,
    ReadyToSubmit,
}

pub fn claude_native_dispatch_prompt_id(marker: &str) -> Option<&str> {
    for prefix in ["typed:", "injected:", "accepted:"] {
        if let Some(prompt_id) = marker.strip_prefix(prefix) {
            return (!prompt_id.is_empty()).then_some(prompt_id);
        }
    }
    marker
        .strip_prefix("submit-wait:")
        .and_then(|rest| rest.rsplit_once(':'))
        .map(|(prompt_id, _)| prompt_id)
        .filter(|prompt_id| !prompt_id.is_empty())
}

/// Decide whether a deferred Enter keystroke is due for the given prompt,
/// based on a `submit-wait:{prompt_id}:{written_at_ms}` marker. An
/// unparseable timestamp submits immediately rather than stalling forever.
pub fn submit_wait_state(marker: Option<&str>, prompt_id: &str, now_ms: u64) -> SubmitWaitState {
    let Some(rest) = marker.and_then(|value| value.strip_prefix("submit-wait:")) else {
        return SubmitWaitState::NotSubmitWait;
    };
    let Some((marked_prompt_id, started_at)) = rest.rsplit_once(':') else {
        return SubmitWaitState::NotSubmitWait;
    };
    if marked_prompt_id != prompt_id {
        return SubmitWaitState::NotSubmitWait;
    }
    match started_at.parse::<u64>() {
        Ok(started_at_ms) if now_ms.saturating_sub(started_at_ms) < CLAUDE_SUBMIT_DELAY_MS => {
            SubmitWaitState::Waiting
        }
        _ => SubmitWaitState::ReadyToSubmit,
    }
}

fn claude_transcript_stop_drain_marker(context_file: &str) -> Option<(String, u64)> {
    let marker = claude_native_marker(context_file)?;
    let payload = marker.strip_prefix(CLAUDE_TRANSCRIPT_STOP_DRAIN_MARKER_PREFIX)?;
    let (prompt_id, stopped_at_ms) = payload.rsplit_once(':')?;
    let stopped_at_ms = stopped_at_ms.parse::<u64>().ok()?;
    (!prompt_id.trim().is_empty()).then(|| (prompt_id.to_string(), stopped_at_ms))
}
