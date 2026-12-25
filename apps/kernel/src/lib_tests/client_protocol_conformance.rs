use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const REQUIRED_SURFACES: &[&str] = &[
    "local_tui",
    "remote_tui",
    "browser_terminal",
    "native_provider_tui",
    "future_native_clients",
];

const REQUIRED_AXES: &[&str] = &[
    "protocol_snapshots",
    "version_rules",
    "reconnect_replay",
    "permissions",
    "attachments",
    "workflow_events",
];

#[derive(Clone, Copy)]
struct Evidence {
    path: &'static str,
    markers: &'static [&'static str],
}

#[test]
fn client_protocol_conformance_gate_covers_required_surfaces_and_axes() {
    let evidence = conformance_evidence();
    let mut failures = Vec::new();
    assert_file_contains(
        "packages/kernel-client/src/kernel-types-provider.ts",
        &[
            "ProviderUsageAccount",
            "AccountUsageSummary",
            "UsageAlertUnit",
            "UsageAlertTarget",
            "UsageAlertRule",
            "SetUsageAlertRequest",
            "AgentUsageSnapshot",
            "AgentConsumptionSummary",
            "used_tokens",
            "target_kernel_id",
        ],
        &mut failures,
    );
    assert_file_contains(
        "apps/kernel/src/local/api/tests/protocol_shapes/usage_snapshot.rs",
        &[
            "usage_snapshot_770_contract_roundtrips_without_private_profiles",
            "usage_snapshot_row537_contract_roundtrips_usage_alerts",
        ],
        &mut failures,
    );
    assert_file_contains(
        "apps/kernel/src/local/api/tests/protocol_shapes/provider_tool_images.rs",
        &["mp10_provider_tool_images_910_snapshot_and_hash"],
        &mut failures,
    );
    assert_file_contains(
        "apps/kernel/src/local/api/tests/protocol_shapes/landing8.rs",
        &[
            "landing8_1003_442_shapes_round_trip",
            "landing8-protocol.json",
        ],
        &mut failures,
    );
    assert_file_contains(
        "packages/kernel-client/src/landing8-protocol.test.ts",
        &[
            "landing8-protocol.json",
            "hideAgentRequest",
            "source_available",
        ],
        &mut failures,
    );

    let expected_surfaces = REQUIRED_SURFACES.iter().copied().collect::<BTreeSet<_>>();
    let actual_surfaces = evidence.keys().copied().collect::<BTreeSet<_>>();
    if actual_surfaces != expected_surfaces {
        failures.push(format!(
            "conformance surfaces mismatch: expected {expected_surfaces:?}, got {actual_surfaces:?}"
        ));
    }

    for surface in REQUIRED_SURFACES {
        let Some(axes) = evidence.get(surface) else {
            failures.push(format!("missing conformance surface `{surface}`"));
            continue;
        };
        for axis in REQUIRED_AXES {
            let Some(items) = axes.get(axis) else {
                failures.push(format!("surface `{surface}` is missing axis `{axis}`"));
                continue;
            };
            if items.is_empty() {
                failures.push(format!("surface `{surface}` axis `{axis}` has no evidence"));
            }
            for item in items {
                assert_evidence_exists(surface, axis, *item, &mut failures);
            }
        }
    }

    assert_file_contains(
        ".github/workflows/ci.yml",
        &[
            "Client protocol conformance gate",
            "@anthropic-ai/claude-code@2.1.296",
            "test \"$(claude --version)\" = \"2.1.296 (Claude Code)\"",
            "cargo test --locked -p chariox-kernel --no-default-features --features test-group-surface client_protocol_conformance",
            "cargo test --workspace",
            "pnpm test",
        ],
        &mut failures,
    );
    let ci_yaml = read_repo_file(".github/workflows/ci.yml");
    let runner_py = read_repo_file("scripts/ci/run-rust-tests.py");
    validate_ci_rust_test_coverage(&ci_yaml, &runner_py, &mut failures);
    assert_file_contains("package.json", &["\"protocol:conformance\""], &mut failures);

    assert!(
        failures.is_empty(),
        "client protocol conformance gate is incomplete:\n{}",
        failures.join("\n")
    );
}

#[test]
fn local_daemon_protocol_version_matches_typescript_kernel_client() {
    let source = read_repo_file("packages/kernel-client/src/kernel-types.ts");
    let typescript_version = parse_typescript_protocol_version(&source);

    assert_eq!(
        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        typescript_version,
        "Rust and TypeScript local daemon protocol versions must stay in lockstep",
    );
}

#[test]
fn kernel_runtime_events_match_typescript_client_contract() {
    let rust_events = rust_kernel_event_names();
    let ts_events = ts_kernel_event_names();

    let missing_in_ts = rust_events
        .difference(&ts_events)
        .cloned()
        .collect::<BTreeSet<_>>();
    assert!(
        missing_in_ts.is_empty(),
        "TypeScript KernelEvent is missing Rust runtime events: {missing_in_ts:?}"
    );

    let unexpected_ts_events = ts_events
        .difference(&rust_events)
        .filter(|event| event.as_str() != "transport_closed")
        .cloned()
        .collect::<BTreeSet<_>>();
    assert!(
        unexpected_ts_events.is_empty(),
        "TypeScript KernelEvent contains unexpected non-synthetic events: {unexpected_ts_events:?}"
    );
}

#[test]
fn cli_dispatch_handles_every_runtime_kernel_event() {
    let rust_events = rust_kernel_event_names();
    let dispatch_cases = ts_dispatch_cases();

    let missing_cases = rust_events
        .difference(&dispatch_cases)
        .cloned()
        .collect::<BTreeSet<_>>();
    assert!(
        missing_cases.is_empty(),
        "CLI kernel event dispatcher is missing runtime event cases: {missing_cases:?}"
    );
    assert!(
        dispatch_cases.contains("transport_closed"),
        "CLI kernel event dispatcher must handle the synthetic transport_closed event",
    );
}

fn conformance_evidence() -> BTreeMap<&'static str, BTreeMap<&'static str, Vec<Evidence>>> {
    BTreeMap::from([
        (
            "local_tui",
            BTreeMap::from([
                (
                    "protocol_snapshots",
                    vec![
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/room_pin.rs",
                            &["mp11_room_pin_588_194_snapshot_and_hash", "LOCAL_DAEMON_PROTOCOL_VERSION", "RELAY_PEER_PROTOCOL_VERSION"],
                        ),
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/async_questions.rs",
                            &["LOCAL_DAEMON_PROTOCOL_VERSION", "RELAY_PEER_PROTOCOL_VERSION", "asking_task_id", "RespondToInteraction"],
                        ),
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/native_spawn_slice.rs",
                            &["LOCAL_DAEMON_PROTOCOL_VERSION", "RequestNativeProviderTurnInteraction"],
                        ),
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/provider_usage_activity.rs",
                            &["LOCAL_DAEMON_PROTOCOL_VERSION", "ApplyWorkflowDesignOp"],
                        ),
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/credential_enrollment.rs",
                            &[
                                "LOCAL_DAEMON_PROTOCOL_VERSION",
                                "ArmDeploymentCredentialEnrollment",
                                "RequestCredentialEnrollmentInteraction",
                            ],
                        ),
                    ],
                ),
                (
                    "version_rules",
                    vec![
                        evidence(
                            "apps/kernel/base/src/local/api/types.rs",
                            &["LOCAL_DAEMON_PROTOCOL_VERSION"],
                        ),
                        evidence(
                            "packages/kernel-client/src/kernel-types.ts",
                            &["LOCAL_DAEMON_PROTOCOL_VERSION = "],
                        ),
                    ],
                ),
                (
                    "reconnect_replay",
                    vec![
                        evidence(
                            "apps/cli/scripts/live-cli-kernel-restart-drill.mjs",
                            &["CLI reconnected state", "reconnect|lost connection"],
                        ),
                        evidence(
                            "apps/cli/src/kernel-event-dispatch-controller.test.ts",
                            &["replay_gap", "transport_closed"],
                        ),
                    ],
                ),
                (
                    "permissions",
                    vec![evidence(
                        "apps/cli/scripts/live-workspace-live-sync-permission-drill.mjs",
                        &[
                            "workspace-live-sync-permission-passed",
                            "respondToInteractionRequest",
                        ],
                    )],
                ),
                (
                    "attachments",
                    vec![
                        evidence(
                            "apps/kernel/src/local/api/tests/workspace_capabilities/shell_and_files.rs",
                            &[
                                "local_request_api_rejects_file_capability_for_unauthorized_attachment",
                            ],
                        ),
                        evidence(
                            "apps/kernel/tests/runtime_integration.rs",
                            &["attachments_can_queue_prompts_and_receive_queue_notifications"],
                        ),
                    ],
                ),
                (
                    "workflow_events",
                    vec![
                        evidence(
                            "apps/cli/scripts/live-multi-user-cli-workflow-drill.mjs",
                            &["multi-user-cli-workflow-drill", "workflow run"],
                        ),
                        evidence(
                            "packages/kernel-client/src/kernel-events.ts",
                            &["workflow_design_op"],
                        ),
                    ],
                ),
            ]),
        ),
        (
            "remote_tui",
            BTreeMap::from([
                (
                    "protocol_snapshots",
                    vec![
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/room_pin.rs",
                            &["mp11_room_pin_588_194_snapshot_and_hash", "LOCAL_DAEMON_PROTOCOL_VERSION", "RELAY_PEER_PROTOCOL_VERSION"],
                        ),
                        evidence(
                            "apps/kernel/src/transport/relay_client/tests/subscriptions.rs",
                            &["resume_from_event_id", "transport_resumed", "replay_gap"],
                        ),
                        evidence(
                            "apps/kernel/src/transport/relay_client/request_errors.rs",
                            &[
                                "room_environment_state_uses_the_shared_relay_request_path",
                                "environment.state.get",
                            ],
                        ),
                    ],
                ),
                (
                    "version_rules",
                    vec![evidence(
                        "docs/PROTOCOL_CAPABILITY_SESSION_WORKFLOW.md",
                        &["breaking changes require a new major protocol version"],
                    )],
                ),
                (
                    "reconnect_replay",
                    vec![
                        evidence(
                            "apps/cli/scripts/live-remote-restart-drill.mjs",
                            &["remote-restart", "home-restart-ok", "worker-restart-ok"],
                        ),
                        evidence(
                            "apps/kernel/src/transport/relay_client/tests/subscriptions.rs",
                            &["relay_subscription_emits_replay_gap_and_snapshot_for_stale_cursor"],
                        ),
                    ],
                ),
                (
                    "permissions",
                    vec![evidence(
                        "apps/cli/scripts/live-remote-workspace-live-sync-permission-drill.mjs",
                        &["remote-workspace-live-sync-permission-live-drill"],
                    )],
                ),
                (
                    "attachments",
                    vec![evidence(
                        "apps/kernel/src/transport/relay_client/tests/remote_agents.rs",
                        &["remote_machine_agents_materialize_file_attachments_on_the_worker"],
                    )],
                ),
                (
                    "workflow_events",
                    vec![evidence(
                        "apps/cli/scripts/live-remote-workflow-runtime-drill.mjs",
                        &["live-workflow-runtime-drill.mjs", "workflow"],
                    )],
                ),
            ]),
        ),
        (
            "browser_terminal",
            BTreeMap::from([
                (
                    "protocol_snapshots",
                    vec![
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/room_pin.rs",
                            &["mp11_room_pin_588_194_snapshot_and_hash", "LOCAL_DAEMON_PROTOCOL_VERSION", "RELAY_PEER_PROTOCOL_VERSION"],
                        ),
                        evidence(
                            "apps/kernel/tests/kernel_websocket_integration/replay_resume.rs",
                            &[
                                "AttachToSessionRequest",
                                "resume_from_event_id",
                                "replay_gap",
                            ],
                        ),
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/room_environment.rs",
                            &[
                                "LOCAL_DAEMON_PROTOCOL_VERSION",
                                "GetRoomEnvironmentState",
                                "GetRoomEnvironmentEvents",
                                "StartRoomEnvironment",
                                "StopRoomEnvironment",
                                "RetryRoomEnvironment",
                                "UpdateRoomEnvironmentViewport",
                                "UpdateRoomEnvironmentPointer",
                                "SetRoomBrowserBar",
                                "RequestRoomEnvironmentInputTakeover",
                                "ReleaseRoomEnvironmentInput",
                                "CancelRoomEnvironmentAction",
                                "RoomEnvironmentState",
                                "RoomEnvironmentEvents",
                                "RoomEnvironmentUpdated",
                                "RoomEnvironmentTakeoverUpdated",
                                "RoomEnvironmentInputReleased",
                                "RoomEnvironmentActionCancellationUpdated",
                                "ListRoomEnvironmentActionHistory",
                                "RoomEnvironmentActionHistoryListed",
                                "submitted_at_ms",
                                "process_lost",
                                "presentation_color",
                                "PointersChanged",
                            ],
                        ),
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/managed_context.rs",
                            &[
                                "LOCAL_DAEMON_PROTOCOL_VERSION",
                                "ManagedContextTransferStatus",
                                "completed_receipt_uses_public_camel_case_shape",
                                "transferId",
                                "archiveSha256",
                                "receiptSha256",
                            ],
                        ),
                        evidence(
                            "packages/kernel-client/src/ipc-room-environment-requests.test.ts",
                            &[
                                "LOCAL_DAEMON_PROTOCOL_VERSION",
                                "GetRoomEnvironmentState",
                                "GetRoomEnvironmentEvents",
                                "StartRoomEnvironment",
                                "StopRoomEnvironment",
                                "RetryRoomEnvironment",
                                "UpdateRoomEnvironmentViewport",
                                "UpdateRoomEnvironmentPointer",
                                "SetRoomBrowserBar",
                                "RequestRoomEnvironmentInputTakeover",
                                "ReleaseRoomEnvironmentInput",
                                "CancelRoomEnvironmentAction",
                                "listRoomEnvironmentActionHistoryRequest",
                                "RoomEnvironmentActionHistoryResponse",
                                "submitted_at_ms",
                                "status: \"completed\"",
                                "presentation_color",
                                "PointersChanged",
                            ],
                        ),
                    ],
                ),
                (
                    "version_rules",
                    vec![evidence(
                        "packages/kernel-client/src/kernel-types.ts",
                        &["LOCAL_DAEMON_PROTOCOL_VERSION = "],
                    )],
                ),
                (
                    "reconnect_replay",
                    vec![evidence(
                        "apps/cli/src/ipc.test.ts",
                        &[
                            "transport_closed",
                            "transport_resumed",
                            "resume_from_event_id",
                        ],
                    )],
                ),
                (
                    "permissions",
                    vec![evidence(
                        "apps/kernel/src/local/api/tests/room_list_projection.rs",
                        &["permission_level", "TerminalType::Web"],
                    )],
                ),
                (
                    "attachments",
                    vec![evidence(
                        "apps/kernel/tests/kernel_websocket_runtime_integration/structured_io.rs",
                        &[
                            "AttachToSessionRequest",
                            "SubmitPromptRequest",
                            "attachments: Vec::new()",
                        ],
                    )],
                ),
                (
                    "workflow_events",
                    vec![evidence(
                        "apps/cli/scripts/live-cloud-relay-drill.mjs",
                        &[
                            "cloud-session-scoped-workflow-assertions",
                            "stale workflow revision mutation",
                        ],
                    )],
                ),
            ]),
        ),
        (
            "native_provider_tui",
            BTreeMap::from([
                (
                    "protocol_snapshots",
                    vec![
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/room_pin.rs",
                            &["mp11_room_pin_588_194_snapshot_and_hash", "LOCAL_DAEMON_PROTOCOL_VERSION", "RELAY_PEER_PROTOCOL_VERSION"],
                        ),
                        evidence(
                            "docs/PROTOCOL.md",
                            &["Native TUI permissions:", "Native TUI Agents"],
                        ),
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/pane_feed.rs",
                            &["pane_feed_1015_snapshot_and_hash", "LOCAL_DAEMON_PROTOCOL_VERSION"],
                        ),
                        evidence(
                            "docs/PROTOCOL.md",
                            &["3.3.2.1 Agent Pane Feed (local 1015)", "text_terminal", "ReportPaneSettings"],
                        ),
                        evidence(
                            "apps/cli/src/native-tui/pane-title.test.ts",
                            &["the title stays on the waiting card until it is settled"],
                        ),
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/native_spawn_slice.rs",
                            &["RequestNativeProviderTurnInteraction"],
                        ),
                    ],
                ),
                (
                    "version_rules",
                    vec![evidence(
                        "packages/kernel-client/src/kernel-types.ts",
                        &["LOCAL_DAEMON_PROTOCOL_VERSION = "],
                    )],
                ),
                (
                    "reconnect_replay",
                    vec![evidence(
                        "apps/cli/scripts/live-remote-native-tui-drill.mjs",
                        &["Runs relay-attached native TUI drills", "provider"],
                    )],
                ),
                (
                    "permissions",
                    vec![evidence(
                        "apps/cli/scripts/live-native-tui-permission-drill.mjs",
                        &["permission interaction", "interaction_submit"],
                    )],
                ),
                (
                    "attachments",
                    vec![evidence(
                        "apps/cli/scripts/live-native-tui-attachment-drill.mjs",
                        &["attachments_forwarded", "submitPromptRequest"],
                    )],
                ),
                (
                    "workflow_events",
                    vec![evidence(
                        "apps/cli/scripts/live-native-tui-workflow-drill.mjs",
                        &["native TUI workflow drill", "invokeWorkflowEndpointRequest"],
                    )],
                ),
            ]),
        ),
        (
            "future_native_clients",
            BTreeMap::from([
                (
                    "protocol_snapshots",
                    vec![
                        evidence(
                            "apps/kernel/src/local/api/tests/protocol_shapes/room_pin.rs",
                            &["mp11_room_pin_588_194_snapshot_and_hash", "LOCAL_DAEMON_PROTOCOL_VERSION", "RELAY_PEER_PROTOCOL_VERSION"],
                        ),evidence(
                        "docs/PROTOCOL_CAPABILITY_SESSION_WORKFLOW.md",
                        &[
                            "Cross-Platform Terminal Conformance Profile",
                            "non-web clients should be validated against the same conformance suite and snapshot expectations",
                        ],
                    )],
                ),
                (
                    "version_rules",
                    vec![
                        evidence(
                            "docs/PROTOCOL_CAPABILITY_SESSION_WORKFLOW.md",
                            &["breaking changes require a new major protocol version"],
                        ),
                        evidence(
                            "packages/kernel-client/src/kernel-types.ts",
                            &["LOCAL_DAEMON_PROTOCOL_VERSION = "],
                        ),
                    ],
                ),
                (
                    "reconnect_replay",
                    vec![evidence(
                        "packages/kernel-client/src/kernel-transport-frames.ts",
                        &["resume_from_event_id", "KernelTransportEventFrame"],
                    )],
                ),
                (
                    "permissions",
                    vec![
                        evidence(
                            "packages/kernel-client/src/ipc-terminal-runtime-requests.ts",
                            &[
                                "RequestNativeProviderTurnInteraction",
                                "armDeploymentCredentialEnrollmentRequest",
                                "requestCredentialEnrollmentInteractionRequest",
                            ],
                        ),
                        evidence(
                            "packages/kernel-client/src/credential-enrollment-requests.test.ts",
                            &["LOCAL_DAEMON_PROTOCOL_VERSION", "timeout_sec"],
                        ),
                    ],
                ),
                (
                    "attachments",
                    vec![evidence(
                        "packages/kernel-client/src/ipc-terminal-runtime-requests.ts",
                        &[
                            "storeTransferredFileRequest",
                            "submitPromptRequest",
                            "attachments",
                        ],
                    )],
                ),
                (
                    "workflow_events",
                    vec![evidence(
                        "packages/kernel-client/src/kernel-types-workflow.ts",
                        &["WorkflowDesignOpForwarded", "WorkflowDesignOp"],
                    )],
                ),
            ]),
        ),
    ])
}

fn evidence(path: &'static str, markers: &'static [&'static str]) -> Evidence {
    Evidence { path, markers }
}

fn assert_evidence_exists(surface: &str, axis: &str, item: Evidence, failures: &mut Vec<String>) {
    let path = repo_root().join(item.path);
    if !path.exists() {
        failures.push(format!(
            "surface `{surface}` axis `{axis}` evidence path missing: {}",
            item.path
        ));
        return;
    }

    assert_file_contains(item.path, item.markers, failures);
}

fn assert_file_contains(path: &str, markers: &[&str], failures: &mut Vec<String>) {
    let source = match std::fs::read_to_string(repo_root().join(path)) {
        Ok(source) => source,
        Err(error) => {
            failures.push(format!("could not read `{path}`: {error}"));
            return;
        }
    };

    for marker in markers {
        if !source.contains(marker) {
            failures.push(format!("`{path}` is missing marker `{marker}`"));
        }
    }
}

fn rust_kernel_event_names() -> BTreeSet<String> {
    let source = read_repo_file("apps/kernel/base/src/transport/kernel_protocol.rs");
    let function_source = source
        .split("pub fn kernel_event_name")
        .nth(1)
        .and_then(|after_start| after_start.split("pub fn event_session_id").next())
        .expect("kernel_event_name function should exist");
    extract_quoted_values_after(function_source, "=> ")
}

fn ts_kernel_event_names() -> BTreeSet<String> {
    let source = read_repo_file("packages/kernel-client/src/kernel-events.ts");
    extract_quoted_values_after(&source, "event: ")
}

fn ts_dispatch_cases() -> BTreeSet<String> {
    let source = read_repo_file("apps/cli/src/kernel-event-dispatch-controller.ts");
    extract_quoted_values_after(&source, "case ")
}

fn extract_quoted_values_after(source: &str, prefix: &str) -> BTreeSet<String> {
    let mut values = BTreeSet::new();
    let mut rest = source;
    while let Some(prefix_offset) = rest.find(prefix) {
        rest = &rest[prefix_offset + prefix.len()..];
        let Some(open_quote) = rest.find('"') else {
            break;
        };
        let after_open = &rest[open_quote + 1..];
        let Some(close_quote) = after_open.find('"') else {
            break;
        };
        values.insert(after_open[..close_quote].to_string());
        rest = &after_open[close_quote + 1..];
    }
    values
}

fn parse_typescript_protocol_version(source: &str) -> u32 {
    let marker = "export const LOCAL_DAEMON_PROTOCOL_VERSION = ";
    let version_source = source
        .split(marker)
        .nth(1)
        .expect("TypeScript protocol version export should exist");
    version_source
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>()
        .parse()
        .expect("TypeScript protocol version should be a number")
}

fn read_repo_file(path: &str) -> String {
    std::fs::read_to_string(repo_root().join(path)).unwrap_or_else(|error| {
        panic!("repo file `{path}` should be readable: {error}");
    })
}

fn validate_ci_rust_test_coverage(ci_yaml: &str, runner_py: &str, failures: &mut Vec<String>) {
    let workflow: serde_yaml::Value = match serde_yaml::from_str(ci_yaml) {
        Ok(value) => value,
        Err(error) => {
            failures.push(format!(
                ".github/workflows/ci.yml is not valid YAML: {error}"
            ));
            return;
        }
    };

    let Some(jobs) = workflow.get("jobs") else {
        failures.push(".github/workflows/ci.yml is missing jobs".to_string());
        return;
    };
    let Some(rust_job) = jobs.get("rust") else {
        failures.push(".github/workflows/ci.yml is missing jobs.rust".to_string());
        return;
    };

    let Some(include) = rust_job
        .get("strategy")
        .and_then(|strategy| strategy.get("matrix"))
        .and_then(|matrix| matrix.get("include"))
        .and_then(serde_yaml::Value::as_sequence)
    else {
        failures.push(
            ".github/workflows/ci.yml jobs.rust.strategy.matrix.include must be a sequence"
                .to_string(),
        );
        return;
    };

    let mut has_workspace_tests_leg = false;
    for entry in include {
        let suite = entry.get("suite").and_then(serde_yaml::Value::as_str);
        if suite == Some("workspace")
            && entry.get("part").and_then(serde_yaml::Value::as_str) == Some("tests")
        {
            has_workspace_tests_leg = true;
        }
    }

    if !has_workspace_tests_leg {
        failures.push(
            ".github/workflows/ci.yml jobs.rust matrix is missing the workspace tests leg (suite: workspace, part: tests)"
                .to_string(),
        );
    }

    let Some(steps) = rust_job
        .get("steps")
        .and_then(serde_yaml::Value::as_sequence)
    else {
        failures.push(".github/workflows/ci.yml jobs.rust.steps must be a sequence".to_string());
        return;
    };

    let mut found_workspace_step = false;
    for step in steps {
        let Some(run) = step.get("run").and_then(serde_yaml::Value::as_str) else {
            continue;
        };
        let step_if = step
            .get("if")
            .and_then(serde_yaml::Value::as_str)
            .unwrap_or("");
        if run.contains("scripts/ci/run-rust-tests.py") && run.contains(" workspace") {
            found_workspace_step = true;
            if !step_if.contains("matrix.suite == 'workspace'")
                || !step_if.contains("matrix.part == 'tests'")
            {
                failures.push(format!(
                    ".github/workflows/ci.yml workspace test step has unexpected `if` condition: `{step_if}`"
                ));
            }
            if !run.contains("--workspace-command cargo test --workspace --exclude chariox-kernel")
            {
                failures.push(
                    ".github/workflows/ci.yml workspace test step must run `--workspace-command cargo test --workspace --exclude chariox-kernel`"
                        .to_string(),
                );
            }
        }
    }

    if !found_workspace_step {
        failures.push(
            ".github/workflows/ci.yml jobs.rust is missing the `scripts/ci/run-rust-tests.py workspace` step"
                .to_string(),
        );
    }

    let Some(kernel_build_job) = jobs.get("rust-kernel-build") else {
        failures.push(".github/workflows/ci.yml is missing jobs.rust-kernel-build".to_string());
        return;
    };
    let has_kernel_build_step = kernel_build_job
        .get("steps")
        .and_then(serde_yaml::Value::as_sequence)
        .is_some_and(|build_steps| {
            build_steps.iter().any(|step| {
                step.get("run")
                    .and_then(serde_yaml::Value::as_str)
                    .is_some_and(|run| {
                        run.contains("scripts/ci/run-rust-tests.py")
                            && run.contains(" kernel-build")
                    })
            })
        });
    if !has_kernel_build_step {
        failures.push(
            ".github/workflows/ci.yml jobs.rust-kernel-build is missing the `scripts/ci/run-rust-tests.py kernel-build` step"
                .to_string(),
        );
    }

    let Some(kernel_job) = jobs.get("rust-kernel") else {
        failures.push(".github/workflows/ci.yml is missing jobs.rust-kernel".to_string());
        return;
    };
    let depends_on_build = match kernel_job.get("needs") {
        Some(serde_yaml::Value::String(name)) => name == "rust-kernel-build",
        Some(serde_yaml::Value::Sequence(items)) => items
            .iter()
            .any(|item| item.as_str() == Some("rust-kernel-build")),
        _ => false,
    };
    if !depends_on_build {
        failures.push(
            ".github/workflows/ci.yml jobs.rust-kernel must depend on `rust-kernel-build`"
                .to_string(),
        );
    }

    let Some(kernel_include) = kernel_job
        .get("strategy")
        .and_then(|strategy| strategy.get("matrix"))
        .and_then(|matrix| matrix.get("include"))
        .and_then(serde_yaml::Value::as_sequence)
    else {
        failures.push(
            ".github/workflows/ci.yml jobs.rust-kernel.strategy.matrix.include must be a sequence"
                .to_string(),
        );
        return;
    };

    const REQUIRED_KERNEL_TARGETS: &[&str] =
        &["state", "group-state", "group-runtime", "group-surface"];
    let mut target_shards: std::collections::BTreeMap<String, Vec<i64>> =
        std::collections::BTreeMap::new();
    let mut missing_shard_entries = false;
    for entry in kernel_include {
        let Some(target) = entry.get("target").and_then(serde_yaml::Value::as_str) else {
            failures.push(
                ".github/workflows/ci.yml has a kernel matrix entry without a string `target`"
                    .to_string(),
            );
            continue;
        };
        let shard = match entry.get("shard").and_then(serde_yaml::Value::as_i64) {
            Some(shard) => shard,
            None => {
                missing_shard_entries = true;
                0
            }
        };
        target_shards
            .entry(target.to_string())
            .or_default()
            .push(shard);
    }

    let Some(kernel_steps) = kernel_job
        .get("steps")
        .and_then(serde_yaml::Value::as_sequence)
    else {
        failures
            .push(".github/workflows/ci.yml jobs.rust-kernel.steps must be a sequence".to_string());
        return;
    };

    let mut found_kernel_step = false;
    for step in kernel_steps {
        let Some(run) = step.get("run").and_then(serde_yaml::Value::as_str) else {
            continue;
        };
        if run.contains("scripts/ci/run-rust-tests.py") && run.contains(" kernel") {
            found_kernel_step = true;
            let target_arg = parse_flag_value(run, "--target");
            let env_test_target = step
                .get("env")
                .and_then(|env| env.get("TEST_TARGET"))
                .and_then(serde_yaml::Value::as_str);
            let target_wired = matches!(
                target_arg.as_deref(),
                Some("${{ matrix.target }}") | Some("\"${{ matrix.target }}\"")
            ) || (matches!(
                target_arg.as_deref(),
                Some("$TEST_TARGET") | Some("\"$TEST_TARGET\"")
            ) && env_test_target == Some("${{ matrix.target }}"));
            if !target_wired {
                failures.push(
                    ".github/workflows/ci.yml kernel step must pass `matrix.target` to `--target`"
                        .to_string(),
                );
            }

            let shard_arg = parse_flag_value(run, "--shard");
            let env_test_shard = step
                .get("env")
                .and_then(|env| env.get("TEST_SHARD"))
                .and_then(serde_yaml::Value::as_str);
            let shard_wired_to_matrix = matches!(
                shard_arg.as_deref(),
                Some("${{ matrix.shard }}") | Some("\"${{ matrix.shard }}\"")
            ) || (matches!(
                shard_arg.as_deref(),
                Some("$TEST_SHARD") | Some("\"$TEST_SHARD\"")
            ) && env_test_shard == Some("${{ matrix.shard }}"));
            let fixed_zero_shard = matches!(shard_arg.as_deref(), Some("0") | Some("\"0\""));

            match parse_flag_value(run, "--shards").and_then(|raw| raw.parse::<i64>().ok()) {
                Some(shard_count) if shard_count >= 1 => {
                    if shard_count > 1 && !shard_wired_to_matrix {
                        failures.push(
                            ".github/workflows/ci.yml kernel shard step must pass `matrix.shard` to `--shard` when `--shards > 1`"
                                .to_string(),
                        );
                    }
                    if shard_count == 1 && !fixed_zero_shard && !shard_wired_to_matrix {
                        failures.push(
                            ".github/workflows/ci.yml kernel shard step must pass `0` or `matrix.shard` to `--shard`"
                                .to_string(),
                        );
                    }
                    if shard_wired_to_matrix && missing_shard_entries {
                        failures.push(
                            ".github/workflows/ci.yml has a kernel matrix entry without an integer `shard`"
                                .to_string(),
                        );
                    }
                    for &required in REQUIRED_KERNEL_TARGETS {
                        match target_shards.get(required) {
                            Some(shards) => validate_shard_set(required, shards, shard_count, failures),
                            None => failures.push(format!(
                                ".github/workflows/ci.yml kernel-lib matrix is missing target `{required}`"
                            )),
                        }
                    }
                    for target in target_shards.keys() {
                        if !REQUIRED_KERNEL_TARGETS.contains(&target.as_str()) {
                            failures.push(format!(
                                ".github/workflows/ci.yml kernel-lib matrix has unknown target `{target}`"
                            ));
                        }
                    }
                }
                _ => {
                    failures.push(
                        ".github/workflows/ci.yml kernel shard step must pass a positive integer `--shards N`"
                            .to_string(),
                    );
                }
            }
        }
    }

    if !found_kernel_step {
        failures.push(
            ".github/workflows/ci.yml jobs.rust-kernel is missing the `scripts/ci/run-rust-tests.py kernel` step"
                .to_string(),
        );
    }

    for marker in [
        "def select_kernel_lib_shard(",
        "tests[shard::count]",
        "\"--list\"",
        "\"--exact\"",
        "len(set(tests)) != len(tests)",
    ] {
        if !runner_py.contains(marker) {
            failures.push(format!(
                "scripts/ci/run-rust-tests.py is missing required shard-partition marker `{marker}`"
            ));
        }
    }
}

fn validate_shard_set(
    target: &str,
    configured: &[i64],
    shard_count: i64,
    failures: &mut Vec<String>,
) {
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    let mut out_of_range = Vec::new();
    for &shard in configured {
        if shard < 0 || shard >= shard_count {
            out_of_range.push(shard);
        } else if !seen.insert(shard) {
            duplicates.insert(shard);
        }
    }
    let missing = (0..shard_count)
        .filter(|shard| !seen.contains(shard))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        failures.push(format!(
            ".github/workflows/ci.yml kernel-lib shard matrix for `{target}` is missing shard(s) {missing:?} required by `--shards {shard_count}` (configured: {configured:?})"
        ));
    }
    if !duplicates.is_empty() {
        failures.push(format!(
            ".github/workflows/ci.yml kernel-lib shard matrix for `{target}` has duplicate shard(s) {duplicates:?} for `--shards {shard_count}`"
        ));
    }
    if !out_of_range.is_empty() {
        failures.push(format!(
            ".github/workflows/ci.yml kernel-lib shard matrix for `{target}` has out-of-range shard(s) {out_of_range:?} for `--shards {shard_count}`"
        ));
    }
}

fn parse_flag_value(command: &str, flag: &str) -> Option<String> {
    let mut tokens = command.split_whitespace();
    while let Some(token) = tokens.next() {
        if token == flag {
            return tokens.next().map(ToString::to_string);
        }
        if let Some(value) = token.strip_prefix(&format!("{flag}=")) {
            return Some(value.to_string());
        }
    }
    None
}

#[test]
fn ci_conformance_gate_fails_naming_a_dropped_kernel_lib_shard() {
    let ci_yaml = read_repo_file(".github/workflows/ci.yml");
    let runner_py = read_repo_file("scripts/ci/run-rust-tests.py");

    let mut clean_failures = Vec::new();
    validate_ci_rust_test_coverage(&ci_yaml, &runner_py, &mut clean_failures);
    assert!(
        clean_failures.is_empty(),
        "real ci.yml should satisfy shard coverage, got: {clean_failures:?}"
    );

    let dropped_group_state = ci_yaml.replace(
        "          - label: kernel library (state group)\n            target: group-state\n",
        "",
    );
    assert_ne!(
        dropped_group_state, ci_yaml,
        "test fixture must remove group-state target from ci.yml"
    );
    let mut dropped_failures = Vec::new();
    validate_ci_rust_test_coverage(&dropped_group_state, &runner_py, &mut dropped_failures);
    assert!(
        dropped_failures
            .iter()
            .any(|msg| msg.contains("missing target `group-state`")),
        "dropping group-state must fail naming group-state, got: {dropped_failures:?}"
    );
}

#[test]
fn ci_conformance_gate_fails_on_duplicate_or_mismatched_kernel_lib_shards() {
    let ci_yaml = read_repo_file(".github/workflows/ci.yml");
    let runner_py = read_repo_file("scripts/ci/run-rust-tests.py");

    let duplicated = ci_yaml.replacen(
        "            target: group-state\n",
        "            target: state\n",
        1,
    );
    let mut dup_failures = Vec::new();
    validate_ci_rust_test_coverage(&duplicated, &runner_py, &mut dup_failures);
    assert!(
        dup_failures
            .iter()
            .any(|msg| msg.contains("missing target `group-state`")),
        "duplicate target fixture must report missing target group-state: {dup_failures:?}"
    );
    assert!(
        dup_failures
            .iter()
            .any(|msg| msg.contains("`state`") && msg.contains("duplicate shard(s) {0}")),
        "duplicate target fixture must report duplicate shard 0 for state: {dup_failures:?}"
    );

    let mismatched_count = ci_yaml.replacen("--shards 1", "--shards 2", 1);
    let mut count_failures = Vec::new();
    validate_ci_rust_test_coverage(&mismatched_count, &runner_py, &mut count_failures);
    assert!(
        count_failures
            .iter()
            .any(|msg| msg.contains("missing shard(s) [1]") && msg.contains("--shards 2")),
        "mismatched --shards 2 must report missing shard 1: {count_failures:?}"
    );
}

#[test]
fn ci_conformance_gate_fails_when_stride_partition_is_removed() {
    let ci_yaml = read_repo_file(".github/workflows/ci.yml");
    let runner_py = read_repo_file("scripts/ci/run-rust-tests.py");

    let broken_runner = runner_py.replace("tests[shard::count]", "tests[:1]");
    let mut failures = Vec::new();
    validate_ci_rust_test_coverage(&ci_yaml, &broken_runner, &mut failures);
    assert!(
        failures
            .iter()
            .any(|msg| msg.contains("tests[shard::count]")),
        "removing stride partition from run-rust-tests.py must fail: {failures:?}"
    );
}

#[test]
fn ci_kernel_lib_stride_partition_covers_every_listed_test_exactly_once() {
    for shard_count in 1..=5usize {
        for total in [shard_count, shard_count + 1, 10, 17] {
            let listed: Vec<String> = (0..total).map(|i| format!("test_{i:02}")).collect();
            let mut covered = Vec::new();
            for shard in 0..shard_count {
                covered.extend(listed.iter().skip(shard).step_by(shard_count).cloned());
            }
            assert_eq!(covered.len(), listed.len());
            covered.sort();
            assert_eq!(covered, listed);
        }
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("kernel crate should live at apps/kernel")
        .to_path_buf()
}
