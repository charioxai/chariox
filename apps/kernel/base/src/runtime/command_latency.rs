// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use serde_json::{json, Value};

use crate::app::{ActivePromptState, ActiveTurnState};
use crate::error::DaemonError;
use crate::local::{KernelConnectionClass, LocalDaemonResponse};
use crate::runtime::command::{KernelCommand, KernelCommandPriority, KernelCommandSource};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandTrace {
    command_id: String,
    command_type: String,
    trace_id: String,
    source: KernelCommandSource,
    connection_class: Option<KernelConnectionClass>,
    priority: KernelCommandPriority,
    submitted_at_ms: u64,
    observation: Option<crate::runtime::request_metrics::RequestObservation>,
    /// Row 546: which browser operation (input, mirror credit, state read ...) and which tab a `kernel_browser` command was for.
    browser_op: Option<String>,
    browser_tab_id: Option<String>,
}

/// The operation name and tab id a browser command names, bounded; neither carries page content or a secret.
fn browser_labels(command: &KernelCommand) -> (Option<String>, Option<String>) {
    let Some(mut request) = command
        .payload
        .get("KernelBrowser")
        .and_then(|value| value.get("command"))
    else {
        return (None, None);
    };
    // A person's Room input and navigation travel inside a Room envelope: the labels are the wrapped operation and tab.
    if request.get("op").and_then(Value::as_str) == Some("room") {
        if let Some(inner) = request.get("command") {
            request = inner;
        }
    }
    let label = |key: &str, limit: usize| {
        request
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| {
                !text.is_empty()
                    && text.len() <= limit
                    && text.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
                    })
            })
            .map(str::to_owned)
    };
    (label("op", 48), label("tab_id", 96))
}

impl CommandTrace {
    pub fn from_command(command: &KernelCommand) -> Self {
        let (browser_op, browser_tab_id) = browser_labels(command);
        Self {
            browser_op,
            browser_tab_id,
            command_id: command.command_id.clone(),
            command_type: command.command_type.clone(),
            trace_id: command.correlation_id.clone(),
            source: command.source.clone(),
            connection_class: command.caller.connection_class,
            priority: command.priority.clone(),
            submitted_at_ms: command.submitted_at_ms,
            observation: crate::runtime::request_metrics::RequestObservation::current(),
        }
    }

    pub fn command_id(&self) -> &str {
        &self.command_id
    }

    pub fn command_type(&self) -> &str {
        &self.command_type
    }

    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    pub fn is_quiet_success(&self) -> bool {
        is_quiet_success_command_type(&self.command_type)
            || (self.command_type == "kernel_browser"
                && self
                    .browser_op
                    .as_deref()
                    .is_some_and(is_quiet_success_browser_op))
    }

    fn fields_at(&self, now_ms: u64) -> Value {
        self.base_fields(now_ms)
    }

    fn base_fields(&self, now_ms: u64) -> Value {
        let mut fields = json!({
            "trace_id": self.trace_id,
            "command_id": self.command_id,
            "command_type": self.command_type,
            "source": command_source_label(&self.source),
            "connection_class": self.connection_class,
            "priority": command_priority_label(&self.priority),
            "submitted_at_ms": self.submitted_at_ms,
            "command_age_ms": elapsed_ms(self.submitted_at_ms, now_ms),
        });
        if let Some(op) = &self.browser_op {
            fields["browser_op"] = json!(op);
        }
        if let Some(tab_id) = &self.browser_tab_id {
            fields["browser_tab_id"] = json!(tab_id);
        }
        fields
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneCommandTrace {
    command: CommandTrace,
    enqueued_at_ms: u64,
    enqueued_at: std::time::Instant,
}

impl LaneCommandTrace {
    pub async fn scope<F: std::future::Future>(&self, future: F) -> F::Output {
        match &self.command.observation {
            Some(observation) => observation.scope(future).await,
            None => future.await,
        }
    }

    pub fn new(command: CommandTrace, enqueued_at_ms: u64) -> Self {
        Self {
            command,
            enqueued_at_ms,
            enqueued_at: std::time::Instant::now(),
        }
    }

    pub fn command_id(&self) -> &str {
        self.command.command_id()
    }

    pub fn command_type(&self) -> &str {
        self.command.command_type()
    }

    fn queue_fields(
        &self,
        lane_kind: &'static str,
        lane_id: &str,
        queue_limit: usize,
        queue_depth_before: usize,
        queue_depth_after: usize,
        now_ms: u64,
    ) -> Value {
        merge_fields(
            self.command.base_fields(now_ms),
            json!({
                "lane_kind": lane_kind,
                "lane_id": lane_id,
                "queue_limit": queue_limit,
                "queue_depth_before": queue_depth_before,
                "queue_depth_after": queue_depth_after,
                "enqueued_at_ms": self.enqueued_at_ms,
                "enqueue_delay_ms": elapsed_ms(self.command.submitted_at_ms, self.enqueued_at_ms),
            }),
        )
    }

    fn dispatch_fields(&self, lane_kind: &'static str, lane_id: &str, now_ms: u64) -> Value {
        merge_fields(
            self.command.base_fields(now_ms),
            json!({
                "lane_kind": lane_kind,
                "lane_id": lane_id,
                "enqueued_at_ms": self.enqueued_at_ms,
                "queue_wait_ms": elapsed_ms(self.enqueued_at_ms, now_ms),
                "submit_to_dispatch_ms": elapsed_ms(self.command.submitted_at_ms, now_ms),
            }),
        )
    }

    fn completion_fields(
        &self,
        lane_kind: &'static str,
        lane_id: &str,
        dispatch_started_at_ms: u64,
        result: &Result<LocalDaemonResponse, DaemonError>,
        now_ms: u64,
    ) -> Value {
        let mut fields = merge_fields(
            self.dispatch_fields(lane_kind, lane_id, now_ms),
            json!({
                "dispatch_started_at_ms": dispatch_started_at_ms,
                "lane_execution_ms": elapsed_ms(dispatch_started_at_ms, now_ms),
                "submit_to_complete_ms": elapsed_ms(self.command.submitted_at_ms, now_ms),
                "status": if result.is_ok() { "ok" } else { "error" },
            }),
        );
        if let Err(error) = result {
            fields = merge_fields(fields, json!({ "error": error.to_string() }));
        }
        fields
    }
}

pub fn now_ms() -> u64 {
    crate::session::unix_epoch_ms()
}

pub fn log_command_received(trace: &CommandTrace) {
    if trace.is_quiet_success() || !sampled(trace.command_id()) {
        return;
    }
    crate::logging::info_with_fields(
        "daemon.command_latency",
        "kernel command received",
        trace.base_fields(now_ms()),
    );
}

pub fn log_command_completed(
    trace: &CommandTrace,
    result: &Result<LocalDaemonResponse, DaemonError>,
) {
    if result.is_ok() && (trace.is_quiet_success() || !sampled(trace.command_id())) {
        return;
    }
    let now_ms = now_ms();
    let mut fields = merge_fields(
        trace.base_fields(now_ms),
        json!({
            "completed_at_ms": now_ms,
            "submit_to_complete_ms": elapsed_ms(trace.submitted_at_ms, now_ms),
            "status": if result.is_ok() { "ok" } else { "error" },
        }),
    );
    if let Err(error) = result {
        fields = merge_fields(fields, failure_fields(error));
    }
    crate::logging::info_with_fields("daemon.command_latency", "kernel command completed", fields);
}

/// The client text of a user-domain refusal never says why; the bounded reason code goes to the kernel log only.
fn failure_fields(error: &DaemonError) -> Value {
    let mut fields = json!({ "error": error.to_string() });
    if let DaemonError::UserDomainRefused { reason } = error {
        fields["refusal_reason"] = json!(reason.code());
    }
    fields
}

pub fn is_quiet_success_command_type(command_type: &str) -> bool {
    matches!(
        command_type,
        "relay.status"
            | "local_browser_renew"
            | "local_terminal_renew"
            | "room_list.public_snapshot.get"
            | "slice.list"
            | "provider.catalog.get"
    )
}

/// High-frequency Browser streaming/long-poll operations whose routine `Ok` completions otherwise
/// flood `journald` during video playback (Row 2271 / 2285). Errors and lifecycle/input ops still log.
pub fn is_quiet_success_browser_op(op: &str) -> bool {
    matches!(
        op,
        "mirror_next"
            | "display_next"
            | "display_park"
            | "display_focus"
            | "display_film"
            | "state_wait"
            | "downloads_wait"
    )
}

pub fn is_quiet_success_kernel_command(command: &KernelCommand) -> bool {
    is_quiet_success_command_type(&command.command_type)
        || (command.command_type == "kernel_browser"
            && browser_labels(command)
                .0
                .as_deref()
                .is_some_and(is_quiet_success_browser_op))
}

pub fn log_lane_enqueued(
    trace: &LaneCommandTrace,
    lane_kind: &'static str,
    lane_id: &str,
    queue_limit: usize,
    queue_depth_before: usize,
    queue_depth_after: usize,
) {
    if !sampled(trace.command_id()) {
        return;
    }
    crate::logging::info_with_fields(
        "daemon.command_latency",
        "kernel command enqueued",
        trace.queue_fields(
            lane_kind,
            lane_id,
            queue_limit,
            queue_depth_before,
            queue_depth_after,
            now_ms(),
        ),
    );
}

pub fn log_lane_enqueue_failed(
    trace: &LaneCommandTrace,
    lane_kind: &'static str,
    lane_id: &str,
    queue_limit: usize,
    queue_depth_before: usize,
    error: &str,
) {
    let fields = merge_fields(
        trace.queue_fields(
            lane_kind,
            lane_id,
            queue_limit,
            queue_depth_before,
            queue_depth_before,
            now_ms(),
        ),
        json!({
            "status": "error",
            "error": error,
        }),
    );
    crate::logging::warn_with_fields(
        "daemon.command_latency",
        "kernel command enqueue failed",
        fields,
    );
}

pub fn log_lane_dispatched(
    trace: &LaneCommandTrace,
    lane_kind: &'static str,
    lane_id: &str,
    dispatch_started_at_ms: u64,
) {
    if let Some(observation) = &trace.command.observation {
        observation.record_queue(trace.enqueued_at.elapsed());
    }
    if !sampled(trace.command_id()) {
        return;
    }
    crate::logging::info_with_fields(
        "daemon.command_latency",
        "kernel command lane dispatched",
        trace.dispatch_fields(lane_kind, lane_id, dispatch_started_at_ms),
    );
}

pub fn log_lane_completed(
    trace: &LaneCommandTrace,
    lane_kind: &'static str,
    lane_id: &str,
    dispatch_started_at_ms: u64,
    result: &Result<LocalDaemonResponse, DaemonError>,
) {
    if result.is_ok() && !sampled(trace.command_id()) {
        return;
    }
    crate::logging::info_with_fields(
        "daemon.command_latency",
        "kernel command lane completed",
        trace.completion_fields(lane_kind, lane_id, dispatch_started_at_ms, result, now_ms()),
    );
}

pub fn log_provider_launch_accepted(
    trace: &CommandTrace,
    run: &crate::provider::RuntimeProviderRun,
    launch_started_at_ms: u64,
    runtime_init_delay_ms: u64,
) {
    if !sampled(trace.command_id()) {
        return;
    }
    let now_ms = now_ms();
    crate::logging::info_with_fields(
        "daemon.provider_latency",
        "provider launch accepted",
        merge_fields(
            merge_fields(trace.fields_at(now_ms), provider_run_fields(run)),
            json!({
                "launch_started_at_ms": launch_started_at_ms,
                "prepare_and_spawn_ms": elapsed_ms(launch_started_at_ms, now_ms),
                "runtime_init_delay_ms": runtime_init_delay_ms,
            }),
        ),
    );
}

pub fn log_provider_runtime_binding_started(
    trace: &CommandTrace,
    run: &crate::provider::RuntimeProviderRun,
    launch_started_at_ms: u64,
) -> u64 {
    let now_ms = now_ms();
    if !sampled(trace.command_id()) {
        return now_ms;
    }
    crate::logging::info_with_fields(
        "daemon.provider_latency",
        "provider runtime binding started",
        merge_fields(
            merge_fields(trace.fields_at(now_ms), provider_run_fields(run)),
            json!({
                "launch_started_at_ms": launch_started_at_ms,
                "binding_started_at_ms": now_ms,
                "launch_to_binding_start_ms": elapsed_ms(launch_started_at_ms, now_ms),
            }),
        ),
    );
    now_ms
}

pub fn log_provider_runtime_binding_succeeded(
    trace: &CommandTrace,
    run: &crate::provider::RuntimeProviderRun,
    launch_started_at_ms: u64,
    binding_started_at_ms: u64,
) {
    log_provider_runtime_binding_completed(
        trace,
        run,
        launch_started_at_ms,
        binding_started_at_ms,
        "ok",
        None,
    );
}

pub fn log_provider_runtime_binding_failed(
    trace: &CommandTrace,
    run: &crate::provider::RuntimeProviderRun,
    launch_started_at_ms: u64,
    binding_started_at_ms: u64,
    error: &DaemonError,
) {
    log_provider_runtime_binding_completed(
        trace,
        run,
        launch_started_at_ms,
        binding_started_at_ms,
        "error",
        Some(error.to_string()),
    );
}

pub fn log_provider_first_response_content(
    run: &crate::provider::RuntimeProviderRun,
    active_turn: Option<&ActiveTurnState>,
) {
    if !sampled(run.id()) {
        return;
    }
    crate::logging::info_with_fields(
        "daemon.provider_latency",
        "provider first response content observed",
        provider_first_output_fields(run, active_turn, now_ms()),
    );
}

pub fn log_provider_turn_completed(
    run: &crate::provider::RuntimeProviderRun,
    active_turn: Option<&ActiveTurnState>,
    prompt_activity: Option<&ActivePromptState>,
) {
    if !sampled(run.id()) {
        return;
    }
    crate::logging::info_with_fields(
        "daemon.provider_latency",
        "provider turn activity completed",
        provider_turn_completion_fields(run, active_turn, prompt_activity, now_ms()),
    );
}

fn sampled(key: &str) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return true;
    }
    static CONFIG: OnceLock<Option<u64>> = OnceLock::new();
    let Some(sample_rate) = *CONFIG.get_or_init(|| {
        let enabled = std::env::var("CHARIOX_PERF_DIAGNOSTICS")
            .ok()
            .is_some_and(|value| matches!(value.trim(), "1" | "true" | "yes" | "on"));
        enabled.then(|| {
            std::env::var("CHARIOX_PERF_DIAGNOSTICS_SAMPLE_RATE")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(100)
                .max(1)
        })
    }) else {
        return false;
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish().is_multiple_of(sample_rate)
}

// MP-08 / MP-09 / MP-10 / MP-11 A12-S02: locate owner-control latency
// without recording the objective, input, receipts or provider payloads.
pub fn log_goal_control_phases(
    task: &str,
    action: &str,
    lookup: std::time::Duration,
    mutation: std::time::Duration,
    effects: std::time::Duration,
    projection: std::time::Duration,
) {
    if !sampled(task) {
        return;
    }
    crate::logging::info_with_fields(
        "daemon.goal_latency",
        "goal control phases completed",
        json!({
            "action": action,
            "lookup_ms": duration_ms(lookup),
            "mutation_ms": duration_ms(mutation),
            "effects_ms": duration_ms(effects),
            "projection_ms": duration_ms(projection),
        }),
    );
}

// MP-08 / MP-09 / MP-10 / MP-11 A12-S02: measure the existing FULL-sync writer.
pub fn log_goal_writer_phases(
    key: &str,
    action: &'static str,
    queue: std::time::Duration,
    begin: std::time::Duration,
    apply: std::time::Duration,
    commit: std::time::Duration,
) {
    if !sampled(key) {
        return;
    }
    crate::logging::info_with_fields(
        "daemon.goal_writer_latency",
        "goal control writer phases completed",
        json!({"action":action,"queue_ms":duration_ms(queue),"begin_ms":duration_ms(begin),
            "apply_ms":duration_ms(apply),"commit_ms":duration_ms(commit)}),
    );
}

fn elapsed_ms(start_ms: u64, end_ms: u64) -> u64 {
    end_ms.saturating_sub(start_ms)
}

fn duration_ms(duration: std::time::Duration) -> u64 {
    duration.as_millis().min(u128::from(u64::MAX)) as u64
}

fn command_source_label(source: &KernelCommandSource) -> &'static str {
    match source {
        KernelCommandSource::LocalCli => "local_cli",
        KernelCommandSource::LocalIpc => "local_ipc",
        KernelCommandSource::RelayClient => "relay_client",
        KernelCommandSource::RelayPeer => "relay_peer",
        KernelCommandSource::DaemonBackground => "daemon_background",
    }
}

fn command_priority_label(priority: &KernelCommandPriority) -> &'static str {
    match priority {
        KernelCommandPriority::Interactive => "interactive",
        KernelCommandPriority::Normal => "normal",
        KernelCommandPriority::Background => "background",
    }
}

fn provider_run_fields(run: &crate::provider::RuntimeProviderRun) -> Value {
    json!({
        "provider_run_id": run.id(),
        "session_id": run.session_id(),
        "agent_id": run.agent_instance_id(),
        "adapter_key": run.adapter_key(),
        "provider": run.provider(),
        "model": run.model(),
    })
}

fn provider_first_output_fields(
    run: &crate::provider::RuntimeProviderRun,
    active_turn: Option<&ActiveTurnState>,
    now_ms: u64,
) -> Value {
    let trace_id = active_turn
        .map(|turn| turn.trace_id.as_str())
        .unwrap_or_else(|| run.id());
    let mut fields = merge_fields(
        json!({
            "trace_id": trace_id,
        }),
        provider_run_fields(run),
    );
    fields = merge_fields(
        fields,
        json!({
            "prompt_id": active_turn.map(|turn| turn.prompt_id.as_str()),
            "turn_started_at_ms": active_turn.map(|turn| turn.started_at_ms),
            "first_output_at_ms": now_ms,
            "provider_run_started_at_ms": run.started_at_ms(),
            "provider_run_to_first_output_ms": elapsed_ms(run.started_at_ms(), now_ms),
            "output_kind": "response_content",
        }),
    );
    if let Some(turn) = active_turn {
        fields = merge_fields(
            fields,
            json!({
                "prompt_to_first_output_ms": elapsed_ms(turn.started_at_ms, now_ms),
            }),
        );
    }
    fields
}

fn provider_turn_completion_fields(
    run: &crate::provider::RuntimeProviderRun,
    active_turn: Option<&ActiveTurnState>,
    prompt_activity: Option<&ActivePromptState>,
    now_ms: u64,
) -> Value {
    let trace_id = active_turn
        .map(|turn| turn.trace_id.as_str())
        .unwrap_or_else(|| run.id());
    let mut fields = merge_fields(
        json!({
            "trace_id": trace_id,
        }),
        provider_run_fields(run),
    );
    fields = merge_fields(
        fields,
        json!({
            "prompt_id": active_turn.map(|turn| turn.prompt_id.as_str()),
            "turn_started_at_ms": active_turn.map(|turn| turn.started_at_ms),
            "completed_at_ms": now_ms,
            "provider_run_started_at_ms": run.started_at_ms(),
            "provider_run_to_completion_ms": elapsed_ms(run.started_at_ms(), now_ms),
            "saw_response_content": prompt_activity.map(|state| state.saw_response_content),
            "completion_recorded": prompt_activity.map(|state| state.completion_recorded),
            "settlement_requested": prompt_activity.map(|state| state.settlement_requested),
            "last_output_to_completion_ms": prompt_activity
                .and_then(|state| state.last_output_at)
                .map(|last_output_at| duration_ms(last_output_at.elapsed())),
        }),
    );
    if let Some(turn) = active_turn {
        fields = merge_fields(
            fields,
            json!({
                "prompt_to_completion_ms": elapsed_ms(turn.started_at_ms, now_ms),
            }),
        );
    }
    fields
}

fn log_provider_runtime_binding_completed(
    trace: &CommandTrace,
    run: &crate::provider::RuntimeProviderRun,
    launch_started_at_ms: u64,
    binding_started_at_ms: u64,
    status: &'static str,
    error: Option<String>,
) {
    if status == "ok" && !sampled(trace.command_id()) {
        return;
    }
    let now_ms = now_ms();
    let mut fields = merge_fields(
        merge_fields(trace.fields_at(now_ms), provider_run_fields(run)),
        json!({
            "launch_started_at_ms": launch_started_at_ms,
            "binding_started_at_ms": binding_started_at_ms,
            "binding_duration_ms": elapsed_ms(binding_started_at_ms, now_ms),
            "launch_to_binding_complete_ms": elapsed_ms(launch_started_at_ms, now_ms),
            "status": status,
        }),
    );
    if let Some(error) = error {
        fields = merge_fields(fields, json!({ "error": error }));
    }
    let message = if status == "ok" {
        "provider runtime binding completed"
    } else {
        "provider runtime binding failed"
    };
    crate::logging::info_with_fields("daemon.provider_latency", message, fields);
}

fn merge_fields(mut base: Value, extra: Value) -> Value {
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::local::{GetDaemonHealthRequest, LocalDaemonRequest};
    use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};
    use crate::runtime::command::KernelCommand;

    #[test]
    fn a_browser_command_log_names_its_operation_and_tab() {
        let mut command = KernelCommand::from_local_request(
            "cmd-browser",
            None,
            None,
            &LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest),
        );
        command.command_type = "kernel_browser".to_string();
        command.payload = json!({"KernelBrowser": {"command": {"op": "mirror_next", "tab_id": "host-tab-255f4063", "subscription_id": "s1"}}});
        let fields = CommandTrace::from_command(&command).base_fields(command.submitted_at_ms);
        assert_eq!(fields["browser_op"], "mirror_next");
        assert_eq!(fields["browser_tab_id"], "host-tab-255f4063");
        // Page content never rides in the labels: anything unbounded or not an identifier is left out.
        command.payload =
            json!({"KernelBrowser": {"command": {"op": "input text", "tab_id": "x".repeat(200)}}});
        let fields = CommandTrace::from_command(&command).base_fields(command.submitted_at_ms);
        assert!(fields.get("browser_op").is_none() && fields.get("browser_tab_id").is_none());
    }

    #[test]
    fn a_room_scoped_browser_command_log_names_the_wrapped_operation_and_tab() {
        use crate::local::{KernelBrowserCommand, KernelBrowserInput, KernelBrowserRequest};
        // The shape a person's Room input really has: the operation and tab are inside the Room envelope.
        let request = LocalDaemonRequest::KernelBrowser(KernelBrowserRequest {
            command: KernelBrowserCommand::Room {
                session_id: "s".to_string(),
                command: Box::new(KernelBrowserCommand::Input {
                    tab_id: "host-tab-1".to_string(),
                    generation: 2,
                    input: KernelBrowserInput::Click {
                        x: 1,
                        y: 1,
                        button: None,
                    },
                }),
            },
        });
        let command = KernelCommand::from_local_request("cmd-room-browser", None, None, &request);
        let fields = CommandTrace::from_command(&command).base_fields(command.submitted_at_ms);
        assert_eq!(fields["browser_op"], "input");
        assert_eq!(fields["browser_tab_id"], "host-tab-1");
    }

    #[test]
    fn command_trace_uses_correlation_id_as_trace_id() {
        let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
        let command = KernelCommand::from_local_request(
            "cmd-health",
            Some("trace-health".to_string()),
            None,
            &request,
        );

        let trace = CommandTrace::from_command(&command);
        let fields = trace.base_fields(command.submitted_at_ms + 7);

        assert_eq!(fields["trace_id"], "trace-health");
        assert_eq!(fields["command_id"], "cmd-health");
        assert_eq!(fields["command_type"], "daemon.health.get");
        assert_eq!(fields["priority"], "normal");
        assert_eq!(fields["command_age_ms"], 7);
        // The kernel's own commands carry no connection class.
        assert!(fields["connection_class"].is_null());
    }

    #[test]
    fn command_trace_names_the_connection_class() {
        let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
        let mut command = KernelCommand::from_local_request("cmd-health", None, None, &request);
        command.caller.connection_class = Some(KernelConnectionClass::Terminal);
        let trace = LaneCommandTrace::new(CommandTrace::from_command(&command), 130);

        let fields = trace.dispatch_fields("session", "session-1", 145);

        assert_eq!(fields["connection_class"], "terminal");
    }

    #[test]
    fn lane_dispatch_fields_include_queue_wait_and_total_age() {
        let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
        let mut command = KernelCommand::from_local_request("cmd-health", None, None, &request);
        command.submitted_at_ms = 100;
        let trace = LaneCommandTrace::new(CommandTrace::from_command(&command), 130);

        let fields = trace.dispatch_fields("session", "session-1", 145);

        assert_eq!(fields["trace_id"], "cmd-health");
        assert_eq!(fields["lane_kind"], "session");
        assert_eq!(fields["lane_id"], "session-1");
        assert_eq!(fields["queue_wait_ms"], 15);
        assert_eq!(fields["submit_to_dispatch_ms"], 45);
    }

    #[test]
    fn mp08_local_browser_renewals_are_quiet_on_success() {
        assert!(is_quiet_success_command_type("local_browser_renew"));
    }

    #[test]
    fn row_2271_high_frequency_browser_streaming_ops_are_quiet_on_success_but_input_is_not() {
        let make_cmd = |payload: Value| {
            let mut command = KernelCommand::from_local_request(
                "cmd-browser-quiet",
                None,
                None,
                &LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest),
            );
            command.command_type = "kernel_browser".to_string();
            command.payload = payload;
            command
        };

        for op in [
            "mirror_next",
            "display_next",
            "display_park",
            "display_focus",
            "display_film",
            "state_wait",
            "downloads_wait",
        ] {
            let cmd = make_cmd(json!({"KernelBrowser": {"command": {"op": op, "tab_id": "t1"}}}));
            assert!(
                is_quiet_success_kernel_command(&cmd),
                "{op} should be quiet on success"
            );
            assert!(CommandTrace::from_command(&cmd).is_quiet_success());
        }

        // Room-wrapped mirror_next is also quiet; user/lifecycle ops remain logged.
        let room_mirror = make_cmd(json!({
            "KernelBrowser": {
                "command": {
                    "op": "room",
                    "session_id": "s1",
                    "command": {"op": "mirror_next", "tab_id": "t1"}
                }
            }
        }));
        assert!(is_quiet_success_kernel_command(&room_mirror));
        assert!(CommandTrace::from_command(&room_mirror).is_quiet_success());

        for op in [
            "input",
            "navigate",
            "open",
            "close",
            "mirror_subscribe",
            "display_subscribe",
            "paste_secret",
        ] {
            let cmd = make_cmd(json!({"KernelBrowser": {"command": {"op": op, "tab_id": "t1"}}}));
            assert!(
                !is_quiet_success_kernel_command(&cmd),
                "{op} must remain logged"
            );
            assert!(!CommandTrace::from_command(&cmd).is_quiet_success());
        }
    }

    #[test]
    fn elapsed_ms_saturates_for_clock_skew() {
        assert_eq!(elapsed_ms(200, 100), 0);
    }

    #[test]
    fn first_output_fields_join_provider_run_to_active_turn_trace() {
        let request =
            LaunchProviderRequest::new("session-1", "dev-stub", "dev-stub", "default", "model-a")
                .with_agent_id("agent-1");
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "dev-stub".to_string(),
            pty_target: Some("pty-1".to_string()),
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let run = crate::provider::RuntimeProviderRun::new("run-1", &request, launch_result);
        let mut turn = ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "run-1".to_string(),
        )
        .with_trace_id("trace-1");
        turn.started_at_ms = 1_000;

        let fields = provider_first_output_fields(&run, Some(&turn), 1_050);

        assert_eq!(fields["trace_id"], "trace-1");
        assert_eq!(fields["provider_run_id"], "run-1");
        assert_eq!(fields["prompt_id"], "prompt-1");
        assert_eq!(fields["prompt_to_first_output_ms"], 50);
        assert_eq!(
            fields["provider_run_to_first_output_ms"],
            1_050_u64.saturating_sub(run.started_at_ms())
        );
    }

    #[test]
    fn completion_fields_include_prompt_tail_state() {
        let request =
            LaunchProviderRequest::new("session-1", "dev-stub", "dev-stub", "default", "model-a")
                .with_agent_id("agent-1");
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "dev-stub".to_string(),
            pty_target: Some("pty-1".to_string()),
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let run = crate::provider::RuntimeProviderRun::new("run-1", &request, launch_result);
        let mut turn = ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "run-1".to_string(),
        )
        .with_trace_id("trace-1");
        turn.started_at_ms = 2_000;
        let activity = ActivePromptState {
            prompt_id: None,
            last_output_at: None,
            saw_response_content: true,
            completion_recorded: true,
            settlement_requested: true,
            active_tools: Default::default(),
            active_tool_started_at_ms: Default::default(),
            active_tool_output: Default::default(),
            active_background_tools: Default::default(),
        };

        let fields = provider_turn_completion_fields(&run, Some(&turn), Some(&activity), 2_075);

        assert_eq!(fields["trace_id"], "trace-1");
        assert_eq!(fields["prompt_id"], "prompt-1");
        assert_eq!(fields["prompt_to_completion_ms"], 75);
        assert_eq!(fields["saw_response_content"], true);
        assert_eq!(fields["completion_recorded"], true);
        assert_eq!(fields["settlement_requested"], true);
    }

    #[test]
    fn a_user_domain_refusal_logs_its_reason_beside_the_client_text() {
        let refused = DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted,
        };
        let fields = failure_fields(&refused);
        assert_eq!(fields["error"], "User-domain request refused");
        assert_eq!(fields["refusal_reason"], "user_domain_not_granted");
        let other = failure_fields(&DaemonError::InvalidConfig {
            field: "port",
            message: "bad",
        });
        assert!(other.get("refusal_reason").is_none());
    }
}
