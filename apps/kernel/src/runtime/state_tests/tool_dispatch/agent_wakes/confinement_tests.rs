// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::durable_state::agent_lifecycle::{InboxEvent, Operation};
use crate::provider::{
    AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
    ProviderClientInterface, ProviderLaunchResult, ProviderWriteAccessMode, RuntimeProviderRun,
};
use crate::session::{PromptQueueItem, PromptStatus};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

struct ConfinementFixture {
    state: KernelRuntimeState,
    run: RuntimeProviderRun,
    task: AgentTaskExecution,
    _worktree: crate::test_support::TestWorktree,
}

#[derive(Clone)]
struct FixtureOptions {
    session_owner: &'static str,
    agent_owner: &'static str,
    prompt_source_user: Option<&'static str>,
    execution_mode: AgentExecutionMode,
    write_access_mode: ProviderWriteAccessMode,
    permission_level: AgentPermissionLevel,
    client_interface: ProviderClientInterface,
    grant_watched_process: bool,
    agent_cli: bool,
    pty_env: BTreeMap<String, String>,
}

impl Default for FixtureOptions {
    fn default() -> Self {
        Self {
            session_owner: crate::session::DEFAULT_LOCAL_USER_ID,
            agent_owner: crate::session::DEFAULT_LOCAL_USER_ID,
            prompt_source_user: Some(crate::session::DEFAULT_LOCAL_USER_ID),
            execution_mode: AgentExecutionMode::Build,
            write_access_mode: ProviderWriteAccessMode::Unrestricted,
            permission_level: AgentPermissionLevel::Yolo,
            client_interface: ProviderClientInterface::Chariox,
            grant_watched_process: false,
            agent_cli: false,
            pty_env: BTreeMap::new(),
        }
    }
}

async fn confinement_fixture(options: FixtureOptions) -> ConfinementFixture {
    let worktree = crate::test_support::TestWorktree::new("watched-confinement");
    let mut app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_owner_user_id(options.session_owner),
        )
        .unwrap();
    let agent = if options.agent_owner == options.session_owner {
        default_agent
    } else {
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_owner_user_id(options.agent_owner),
            )
            .unwrap()
    };
    let mut request =
        LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "test-model")
            .with_agent_id(agent.id())
            .with_execution_mode(options.execution_mode)
            .with_permission_level(options.permission_level)
            .with_client_interface(options.client_interface);
    request.write_access_mode = options.write_access_mode;
    if options.agent_cli {
        request.agent_cli_endpoint = Some("ws://127.0.0.1:43651".into());
        request = request.with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
            "http://127.0.0.1:43652/mcp",
            "fixture-only",
        ));
    }
    let mut run = RuntimeProviderRun::new(
        "confinement-test-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "confinement-test".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: options.pty_env,
            pty_env_remove: vec![],
            working_directory: Some(worktree.path().to_path_buf()),
            structured_endpoint: None,
        },
    );
    let prompt_id = "confinement-turn";
    let ledger::Outcome::Task(task) = app
        .durable_state_store()
        .agent_lifecycle(Operation::Begin {
            owner: options.agent_owner.into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt_id.into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("task required")
    };
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let state = router.runtime_state();
    if let Some(source_user) = options.prompt_source_user {
        let prompt = PromptQueueItem::new(
            prompt_id,
            "confinement-attachment",
            agent.id(),
            "run test",
            PromptStatus::Running,
        )
        .with_source_attribution("confinement-client", source_user);
        let live_session = state.owned.session_store.get_session(session.id()).unwrap();
        state
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&live_session, prompt, false)
            .unwrap();
    }
    if options.grant_watched_process {
        state.watched_process_grants.allow(agent.id());
    }
    ConfinementFixture {
        state,
        run,
        task,
        _worktree: worktree,
    }
}

fn yield_and_settle(
    state: &KernelRuntimeState,
    task: &AgentTaskExecution,
    run_id: &str,
    registrations: Vec<String>,
) {
    let store = &state.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations,
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "wait for watched process".into(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: task.room_id.clone(),
            agent: task.agent_id.clone(),
            prompt: task.prompt_id.clone(),
            run: run_id.into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
}

async fn wait_for_wake_answer(
    state: &KernelRuntimeState,
    task: &AgentTaskExecution,
    wake_id: &str,
) -> (serde_json::Value, Vec<InboxEvent>) {
    let store = &state.owned.durable_state_store;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        state.deliver_process_waits();
        let events: Vec<InboxEvent> = store.agent_inbox(&task.room_id, &task.agent_id, 0).unwrap();
        if let Some(answer) = events.iter().find_map(|event| {
            let answer = &event.payload["public_answer"];
            (answer["wake_id"] == wake_id).then(|| answer.clone())
        }) {
            return (answer, events);
        }
        assert!(
            Instant::now() < deadline,
            "completion for {wake_id} never arrived: wakes={:?} inbox={:?}",
            store
                .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
                .unwrap(),
            events
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn watched_command_uses_the_starting_runs_cli_without_inheriting_host_state() {
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    let f = confinement_fixture(FixtureOptions {
        agent_cli: true,
        ..FixtureOptions::default()
    })
    .await;
    let reply = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "agent cli",
                "argv": ["/bin/sh", "-c", concat!(
                    "test \"$CHARIOX_KERNEL_URL\" = ws://127.0.0.1:43651 && ",
                    "test -n \"$CHARIOX_AGENT_CLI_TOKEN\" && ",
                    "test -z \"$CHARIOX_HOME\" && ",
                    "test \"$CHARIOX_KERNEL_STATE_CONFINED\" = 1"
                )],
            }),
            &f.task,
        )
        .await
        .unwrap();
    let wake = reply["wake_id"].as_str().unwrap();
    let registration = reply["registration_id"].as_str().unwrap().to_string();
    yield_and_settle(&f.state, &f.task, f.run.id(), vec![registration]);
    let (answer, _) = wait_for_wake_answer(&f.state, &f.task, wake).await;
    f.state.owned.agent_wakes.processes.shutdown();
    assert_eq!(answer["exit_code"], 0, "{answer}");
}

/// Row 2775: a watched process acts on the words that started it, like a job, and its credential
/// names it.
#[tokio::test]
async fn a_watched_process_keeps_acting_on_the_words_that_started_it() {
    use crate::runtime::state::owner_consent::OwnerConsent;
    use crate::session::PromptWriter;
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    for (starts, writes_later, expected) in [
        (
            PromptWriter::Person,
            PromptWriter::Guest,
            OwnerConsent::OwnerAgentAutonomous,
        ),
        (
            PromptWriter::Guest,
            PromptWriter::Person,
            OwnerConsent::Guest,
        ),
    ] {
        let f = confinement_fixture(FixtureOptions {
            agent_cli: true,
            ..FixtureOptions::default()
        })
        .await;
        let wrote = |writer| {
            f.state
                .note_someone_writes(&f.task.room_id, &f.task.agent_id, Ok((writer, None)))
                .expect("the turn runs")
        };
        wrote(starts);
        let reply = f
            .state
            .dispatch_agent_wake_tool(
                Some(&f.run),
                "chariox.events.process",
                &serde_json::json!({
                    "label": "whose words",
                    "argv": ["/bin/sh", "-c", "case \"$CHARIOX_AGENT_CLI_TOKEN\" in *.wake-*.*) ;; *) exit 3;; esac"],
                }),
                &f.task,
            )
            .await
            .unwrap();
        let wake = reply["wake_id"].as_str().unwrap();
        wrote(writes_later);
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "from-the-process",
            None,
            None,
            &crate::local::LocalDaemonRequest::GetDaemonHealth(
                crate::local::GetDaemonHealthRequest,
            ),
        );
        command.caller.background_work = Some(wake.into());
        assert_eq!(f.state.owner_consent(&command), expected);
        let registration = reply["registration_id"].as_str().unwrap().to_string();
        yield_and_settle(&f.state, &f.task, f.run.id(), vec![registration]);
        let (answer, _) = wait_for_wake_answer(&f.state, &f.task, wake).await;
        f.state.owned.agent_wakes.processes.shutdown();
        assert_eq!(answer["exit_code"], 0, "{answer}");
        // What it left running speaks for nobody any more, though the agent works on.
        assert_eq!(f.state.owner_consent(&command), OwnerConsent::Unverified);
    }
}

#[tokio::test]
async fn default_watched_process_reports_confined_and_keeps_confinement_active() {
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    let f = confinement_fixture(FixtureOptions::default()).await;
    let reply = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "default-confined",
                "match_text": "marker=1",
                "argv": [
                    "/bin/sh",
                    "-c",
                    "printf 'marker=%s\\n' \"${CHARIOX_KERNEL_STATE_CONFINED:-unset}\""
                ],
            }),
            &f.task,
        )
        .await
        .expect("default confined watched process should start");
    assert_eq!(
        reply["confinement"], "confined",
        "default tool reply must report confined mode: {reply}"
    );
    let wake_id = reply["wake_id"].as_str().unwrap().to_string();
    let reg_id = reply["registration_id"].as_str().unwrap().to_string();
    yield_and_settle(&f.state, &f.task, f.run.id(), vec![reg_id]);
    let (answer, events) = wait_for_wake_answer(&f.state, &f.task, &wake_id).await;
    f.state.owned.agent_wakes.processes.shutdown();

    assert_eq!(answer["exit_code"], 0, "{answer}");
    assert_eq!(
        answer["confinement"], "confined",
        "completion answer must report confined mode: {answer}"
    );
    assert!(
        answer["output_tail"]
            .as_str()
            .unwrap_or("")
            .contains("marker=1"),
        "default watched process must still run inside kernel state confinement: {answer}"
    );
    let matched = events
        .iter()
        .find(|e| e.kind == "process_output_matched" && e.payload["wake_id"] == wake_id)
        .expect("process_output_matched event should be recorded");
    assert_eq!(
        matched.payload["confinement"], "confined",
        "match event must report confined mode: {:?}",
        matched.payload
    );
}

#[tokio::test]
async fn owner_full_access_unconfined_watched_process_runs_outside_bwrap_and_reports_mode() {
    let f = confinement_fixture(FixtureOptions::default()).await;
    let argv: Vec<String> = if crate::test_support::has_user_namespaces() {
        vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf 'marker=%s home=%s token=%s\\n' \"${CHARIOX_KERNEL_STATE_CONFINED:-unset}\" \"${CHARIOX_HOME:-unset}\" \"${CHARIOX_RELAY_TOKEN:-unset}\"; bwrap --dev-bind / / --unshare-user --unshare-pid -- echo NS_OK_391".into(),
        ]
    } else {
        vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf 'marker=%s home=%s token=%s NS_OK_391\\n' \"${CHARIOX_KERNEL_STATE_CONFINED:-unset}\" \"${CHARIOX_HOME:-unset}\" \"${CHARIOX_RELAY_TOKEN:-unset}\"".into(),
        ]
    };
    let reply = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "unconfined-ns-test",
                "match_text": "NS_OK_391",
                "argv": argv,
                "confinement": "unconfined",
            }),
            &f.task,
        )
        .await
        .expect("owner full-access unconfined watched process should start");
    assert_eq!(
        reply["confinement"], "unconfined",
        "tool reply must report unconfined mode: {reply}"
    );
    let wake_id = reply["wake_id"].as_str().unwrap().to_string();
    let reg_id = reply["registration_id"].as_str().unwrap().to_string();
    yield_and_settle(&f.state, &f.task, f.run.id(), vec![reg_id]);
    let (answer, events) = wait_for_wake_answer(&f.state, &f.task, &wake_id).await;
    f.state.owned.agent_wakes.processes.shutdown();

    assert_eq!(answer["exit_code"], 0, "{answer}");
    assert_eq!(
        answer["confinement"], "unconfined",
        "completion answer must report unconfined mode: {answer}"
    );
    let tail = answer["output_tail"].as_str().unwrap_or("");
    assert!(
        tail.contains("marker=unset"),
        "unconfined process must not be wrapped by state confinement: {answer}"
    );
    assert!(
        tail.contains("home=unset") && tail.contains("token=unset"),
        "unconfined process must still scrub kernel control env vars: {answer}"
    );
    assert!(
        tail.contains("NS_OK_391"),
        "unconfined namespace-using command must succeed: {answer}"
    );
    let matched = events
        .iter()
        .find(|e| e.kind == "process_output_matched" && e.payload["wake_id"] == wake_id)
        .expect("process_output_matched event should be recorded");
    assert_eq!(
        matched.payload["confinement"], "unconfined",
        "match event must report unconfined mode: {:?}",
        matched.payload
    );
}

#[tokio::test]
async fn unconfined_watched_process_refuses_guest_non_owner_and_restricted_callers() {
    let cases = [
        (
            "guest-prompt-source",
            FixtureOptions {
                prompt_source_user: Some("guest-user"),
                ..Default::default()
            },
        ),
        (
            "non-owner-agent",
            FixtureOptions {
                agent_owner: "other-user",
                prompt_source_user: Some("other-user"),
                ..Default::default()
            },
        ),
        (
            "non-owner-room",
            FixtureOptions {
                session_owner: "other-user",
                agent_owner: "other-user",
                prompt_source_user: Some("other-user"),
                ..Default::default()
            },
        ),
        (
            "permission-required-even-with-grant",
            FixtureOptions {
                permission_level: AgentPermissionLevel::Required,
                grant_watched_process: true,
                ..Default::default()
            },
        ),
        (
            "native-tui-yolo",
            FixtureOptions {
                client_interface: ProviderClientInterface::NativeTui,
                ..Default::default()
            },
        ),
        (
            "plan-mode",
            FixtureOptions {
                execution_mode: AgentExecutionMode::Plan,
                ..Default::default()
            },
        ),
        (
            "managed-write-access",
            FixtureOptions {
                write_access_mode: ProviderWriteAccessMode::WorkspaceLiveSyncManaged,
                ..Default::default()
            },
        ),
        (
            "tracked-write-access",
            FixtureOptions {
                write_access_mode: ProviderWriteAccessMode::WorkspaceLiveSyncTracked,
                ..Default::default()
            },
        ),
    ];

    for (name, options) in cases {
        let f = confinement_fixture(options).await;
        let timed = tokio::time::timeout(
            Duration::from_secs(5),
            f.state.dispatch_agent_wake_tool(
                Some(&f.run),
                "chariox.events.process",
                &serde_json::json!({
                    "label": format!("refuse-{name}"),
                    "argv": ["/bin/true"],
                    "confinement": "unconfined",
                }),
                &f.task,
            ),
        )
        .await;
        f.state.owned.agent_wakes.processes.shutdown();
        let result = timed.unwrap_or_else(|_| {
            panic!("case {name} blocked waiting for approval instead of refusing unconfined mode")
        });
        assert!(
            result.is_err(),
            "case {name} must refuse unconfined watched process: {result:?}"
        );
        assert!(
            f.state
                .owned
                .durable_state_store
                .agent_wakes(Some(&f.task.room_id), Some(&f.task.agent_id))
                .unwrap()
                .is_empty(),
            "case {name} must not record a wake on refusal"
        );
    }

    // Invalid confinement values and confinement combined with pid must also be refused.
    let f = confinement_fixture(FixtureOptions::default()).await;
    for bad in [
        serde_json::json!({"label": "bad-str", "argv": ["/bin/true"], "confinement": "none"}),
        serde_json::json!({"label": "bad-bool", "argv": ["/bin/true"], "confinement": true}),
        serde_json::json!({"label": "pid-with-confinement", "pid": std::process::id(), "confinement": "unconfined"}),
    ] {
        let result = f
            .state
            .dispatch_agent_wake_tool(Some(&f.run), "chariox.events.process", &bad, &f.task)
            .await;
        assert!(
            result.is_err(),
            "invalid confinement request must be refused: {bad} -> {result:?}"
        );
    }
    f.state.owned.agent_wakes.processes.shutdown();
    assert!(f
        .state
        .owned
        .durable_state_store
        .agent_wakes(Some(&f.task.room_id), Some(&f.task.agent_id))
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn unconfined_watched_process_is_refused_when_managed_isolation_is_required() {
    crate::test_support::isolated_env_test!();
    std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");
    let f = confinement_fixture(FixtureOptions::default()).await;
    let result = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "managed-refuse",
                "argv": ["/bin/true"],
                "confinement": "unconfined",
            }),
            &f.task,
        )
        .await;
    std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");
    f.state.owned.agent_wakes.processes.shutdown();
    assert!(
        result.is_err(),
        "managed provider isolation must refuse unconfined watched processes: {result:?}"
    );
    assert!(f
        .state
        .owned
        .durable_state_store
        .agent_wakes(Some(&f.task.room_id), Some(&f.task.agent_id))
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn process_tool_schema_exposes_confinement_option() {
    let spec = crate::transport::runtime_tools::agent_event_tool_specs()
        .into_iter()
        .find(|spec| spec.name == "chariox.events.process")
        .expect("chariox.events.process spec");
    assert_eq!(
        spec.input_schema["properties"]["confinement"]["enum"],
        serde_json::json!(["confined", "unconfined"])
    );
}

#[tokio::test]
async fn direct_start_enforces_unconfined_authority_and_dedup_reports_confinement() {
    // Defense-in-depth: even a direct call to start_agent_process refuses an unconfined wake
    // when the run does not hold Chariox Full-access owner authority.
    let restricted = confinement_fixture(FixtureOptions {
        permission_level: AgentPermissionLevel::Required,
        ..Default::default()
    })
    .await;
    let mut wake = new_wake(
        &restricted.task,
        "process",
        "direct-unconfined".into(),
        crate::session::unix_epoch_ms(),
    );
    wake.command = vec!["/bin/true".into()];
    wake.detail = serde_json::json!({"confinement": "unconfined"});
    let cwd = restricted.run.working_directory().unwrap().to_path_buf();
    let denied = restricted
        .state
        .start_agent_process(
            wake,
            vec!["/bin/true".into()],
            cwd,
            &restricted.task.task_id,
            &restricted.task.prompt_id,
            &restricted.run,
        )
        .await;
    restricted.state.owned.agent_wakes.processes.shutdown();
    assert!(
        denied.is_err(),
        "direct start_agent_process must refuse unconfined without Full access: {denied:?}"
    );
    assert!(restricted
        .state
        .owned
        .durable_state_store
        .agent_wakes(
            Some(&restricted.task.room_id),
            Some(&restricted.task.agent_id),
        )
        .unwrap()
        .is_empty());

    // Deduplication returns the existing unconfined wake with its confinement mode,
    // and does not deduplicate across different confinement modes.
    let f = confinement_fixture(FixtureOptions::default()).await;
    let unconfined_args = serde_json::json!({
        "label": "dedup-confinement",
        "argv": ["/bin/sleep", "30"],
        "confinement": "unconfined",
    });
    let confined_args = serde_json::json!({
        "label": "dedup-confinement",
        "argv": ["/bin/sleep", "30"],
        "confinement": "confined",
    });
    let first = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &unconfined_args,
            &f.task,
        )
        .await
        .expect("first unconfined watch should start");
    let second = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &unconfined_args,
            &f.task,
        )
        .await
        .expect("second identical unconfined watch should deduplicate");
    let third = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &confined_args,
            &f.task,
        )
        .await
        .expect("confined watch with same argv/label should not deduplicate against unconfined");
    f.state.owned.agent_wakes.processes.shutdown();
    assert_eq!(first["confinement"], "unconfined");
    assert_eq!(second["already_watching"], true);
    assert_eq!(second["wake_id"], first["wake_id"]);
    assert_eq!(second["confinement"], "unconfined");
    assert_ne!(third["wake_id"], first["wake_id"]);
    assert_eq!(third["confinement"], "confined");
}

#[tokio::test]
async fn row1294_unconfined_timeout_enforces_deadline_and_cleans_disposable_home() {
    let f = confinement_fixture(FixtureOptions::default()).await;
    let before = crate::session::unix_epoch_ms();
    let reply = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-timeout",
                "confinement": "unconfined",
                "timeout_ms": 1_000,
                "disposable_home": true,
                "argv": ["/bin/sleep", "30"],
            }),
            &f.task,
        )
        .await
        .expect("unconfined watched process with timeout_ms and disposable_home should start");

    assert_eq!(reply["confinement"], "unconfined", "{reply}");
    let deadline_ms = reply["deadline_ms"]
        .as_u64()
        .expect("unconfined response must include deadline_ms");
    assert!(
        deadline_ms >= before + 1_000 && deadline_ms <= before + 15_000,
        "deadline_ms should match requested timeout_ms: before={before} reply={reply}"
    );
    let disposable_home = std::path::PathBuf::from(
        reply["disposable_home"]
            .as_str()
            .expect("disposable_home path must be returned"),
    );
    let tmp_dir = std::path::PathBuf::from(
        reply["tmp_dir"]
            .as_str()
            .expect("tmp_dir path must be returned"),
    );
    let disposable_root = disposable_home
        .parent()
        .expect("disposable_home must sit under its private root")
        .to_path_buf();
    assert!(
        disposable_home.is_dir() && tmp_dir.is_dir(),
        "disposable directories must exist while process runs"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let root_mode = std::fs::metadata(&disposable_root)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let home_mode = std::fs::metadata(&disposable_home)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(root_mode, 0o700, "disposable root must be 0700");
        assert_eq!(home_mode, 0o700, "disposable CHARIOX_HOME must be 0700");
    }

    let wake_id = reply["wake_id"].as_str().unwrap().to_string();
    let reg_id = reply["registration_id"].as_str().unwrap().to_string();
    yield_and_settle(&f.state, &f.task, f.run.id(), vec![reg_id]);
    let (answer, _) = wait_for_wake_answer(&f.state, &f.task, &wake_id).await;
    f.state.owned.agent_wakes.processes.shutdown();

    assert_eq!(answer["confinement"], "unconfined", "{answer}");
    assert_eq!(
        answer["timed_out"], true,
        "expired watched process must report timed_out=true: {answer}"
    );
    assert!(
        answer["output_tail"]
            .as_str()
            .unwrap_or("")
            .contains("timed out"),
        "output_tail should mention timeout: {answer}"
    );
    assert!(
        !disposable_root.exists(),
        "disposable root {} must be removed after timeout settlement",
        disposable_root.display()
    );
}

#[tokio::test]
async fn row1294_disposable_home_isolates_env_forwards_display_and_cleans_on_exit() {
    let mut pty_env = BTreeMap::new();
    pty_env.insert("DISPLAY".into(), ":99".into());
    pty_env.insert("WAYLAND_DISPLAY".into(), "wayland-9".into());
    pty_env.insert("XAUTHORITY".into(), "/tmp/row1294-xauth".into());
    pty_env.insert("CHARIOX_RELAY_TOKEN".into(), "must-never-leak".into());
    let f = confinement_fixture(FixtureOptions {
        pty_env,
        ..FixtureOptions::default()
    })
    .await;
    let before = crate::session::unix_epoch_ms();
    let reply = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-disposable-env",
                "confinement": "unconfined",
                "disposable_home": true,
                "argv": [
                    "/bin/sh",
                    "-c",
                    "printf 'home=%s tmp=%s xcfg=%s xcache=%s xdata=%s xrun=%s disp=%s way=%s xauth=%s tok=%s\\n' \"$CHARIOX_HOME\" \"$TMPDIR\" \"$XDG_CONFIG_HOME\" \"$XDG_CACHE_HOME\" \"$XDG_DATA_HOME\" \"$XDG_RUNTIME_DIR\" \"${DISPLAY:-unset}\" \"${WAYLAND_DISPLAY:-unset}\" \"${XAUTHORITY:-unset}\" \"${CHARIOX_RELAY_TOKEN:-unset}\"; echo ok > \"$CHARIOX_HOME/probe.txt\""
                ],
            }),
            &f.task,
        )
        .await
        .expect("unconfined disposable_home watch should start");

    // Default TTL on unconfined without explicit timeout_ms is 15 minutes (900_000 ms).
    let deadline_ms = reply["deadline_ms"]
        .as_u64()
        .expect("default unconfined watch must include 15m deadline_ms");
    assert!(
        deadline_ms >= before + 895_000 && deadline_ms <= before + 920_000,
        "default unconfined deadline_ms should be ~15 min: before={before} reply={reply}"
    );
    let disposable_home = std::path::PathBuf::from(reply["disposable_home"].as_str().unwrap());
    let tmp_dir = std::path::PathBuf::from(reply["tmp_dir"].as_str().unwrap());
    let disposable_root = disposable_home.parent().unwrap().to_path_buf();

    let wake_id = reply["wake_id"].as_str().unwrap().to_string();
    let reg_id = reply["registration_id"].as_str().unwrap().to_string();
    yield_and_settle(&f.state, &f.task, f.run.id(), vec![reg_id]);
    let (answer, _) = wait_for_wake_answer(&f.state, &f.task, &wake_id).await;
    f.state.owned.agent_wakes.processes.shutdown();

    assert_eq!(answer["exit_code"], 0, "{answer}");
    assert_ne!(answer["timed_out"], true, "{answer}");
    let tail = answer["output_tail"].as_str().unwrap_or("");
    assert!(
        tail.contains(&format!("home={}", disposable_home.display())),
        "CHARIOX_HOME must point to disposable home: {tail}"
    );
    assert!(
        tail.contains(&format!("tmp={}", tmp_dir.display())),
        "TMPDIR must point to disposable tmp: {tail}"
    );
    assert!(
        tail.contains(&format!(
            "xcfg={}",
            disposable_root.join("xdg-config").display()
        )) && tail.contains(&format!(
            "xcache={}",
            disposable_root.join("xdg-cache").display()
        )) && tail.contains(&format!(
            "xdata={}",
            disposable_root.join("xdg-data").display()
        )) && tail.contains(&format!(
            "xrun={}",
            disposable_root.join("xdg-runtime").display()
        )),
        "XDG_* directories must be isolated under disposable root: {tail}"
    );
    assert!(
        tail.contains("disp=:99")
            && tail.contains("way=wayland-9")
            && tail.contains("xauth=/tmp/row1294-xauth"),
        "display env must pass through for unconfined browser drills: {tail}"
    );
    assert!(
        tail.contains("tok=unset"),
        "kernel secrets must remain scrubbed in unconfined disposable_home: {tail}"
    );
    assert!(
        !disposable_root.exists(),
        "disposable root {} must be cleaned up after normal exit",
        disposable_root.display()
    );
}

#[tokio::test]
async fn row1294_timeout_and_disposable_home_survive_hot_reload_and_clean_up() {
    let f = confinement_fixture(FixtureOptions::default()).await;
    let reply = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-reload-timeout",
                "confinement": "unconfined",
                "timeout_ms": 2_000,
                "disposable_home": true,
                "argv": ["/bin/sleep", "30"],
            }),
            &f.task,
        )
        .await
        .expect("unconfined watched process should start");
    let wake_id = reply["wake_id"].as_str().unwrap().to_string();
    let reg_id = reply["registration_id"].as_str().unwrap().to_string();
    let disposable_home = std::path::PathBuf::from(reply["disposable_home"].as_str().unwrap());
    let disposable_root = disposable_home.parent().unwrap().to_path_buf();
    yield_and_settle(&f.state, &f.task, f.run.id(), vec![reg_id]);

    // Hand over as a hot reload does: disposable_root must NOT be deleted during handover.
    let transfers = f.state.owned.agent_wakes.processes.hand_over();
    assert_eq!(transfers.len(), 1, "active watched process must hand over");
    assert!(
        disposable_root.is_dir(),
        "disposable root must stay intact across hot-reload handover"
    );
    let mut handed_over = Vec::new();
    let mut held_resources = Vec::new();
    for transfer in transfers {
        for pipe in transfer.pipes {
            std::mem::forget(pipe);
        }
        if let Some(resources) = transfer.resources {
            held_resources.push(resources);
        }
        handed_over.push(transfer.handover);
    }
    f.state.owned.agent_wakes.processes.live_clear_for_test();
    tokio::time::sleep(Duration::from_millis(250)).await;
    f.state
        .owned
        .agent_wakes
        .processes
        .clear_stopping_for_test();

    // Re-adopt and verify the preserved deadline terminates the process and cleans up.
    f.state
        .adopt_watched_processes(handed_over, crate::session::unix_epoch_ms())
        .expect("adopted watched process should resume supervision");
    let (answer, _) = wait_for_wake_answer(&f.state, &f.task, &wake_id).await;
    f.state.owned.agent_wakes.processes.shutdown();
    drop(held_resources);

    assert_eq!(
        answer["timed_out"], true,
        "adopted process must still enforce its pre-reload deadline: {answer}"
    );
    assert!(
        !disposable_root.exists(),
        "disposable root {} must be removed after adopted process times out",
        disposable_root.display()
    );
}

#[tokio::test]
async fn row1294_disposable_home_cleans_up_on_cancel_and_shutdown() {
    let f = confinement_fixture(FixtureOptions::default()).await;
    let reply = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-cancel",
                "confinement": "unconfined",
                "disposable_home": true,
                "argv": ["/bin/sleep", "30"],
            }),
            &f.task,
        )
        .await
        .expect("unconfined process should start");
    let wake_id = reply["wake_id"].as_str().unwrap().to_string();
    let disposable_root = std::path::PathBuf::from(reply["disposable_home"].as_str().unwrap())
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(disposable_root.is_dir());

    let cancel = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.cancel_wake",
            &serde_json::json!({ "wake_id": wake_id }),
            &f.task,
        )
        .await
        .expect("cancel_wake should succeed");
    assert_eq!(cancel["process_signalled"], true, "{cancel}");
    let wait_until = Instant::now() + Duration::from_secs(10);
    while disposable_root.exists() && Instant::now() < wait_until {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !disposable_root.exists(),
        "disposable root must be removed after cancel_wake settles"
    );

    // Second process stopped by kernel shutdown.
    let reply2 = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-shutdown",
                "confinement": "unconfined",
                "disposable_home": true,
                "argv": ["/bin/sleep", "30"],
            }),
            &f.task,
        )
        .await
        .expect("second unconfined process should start");
    let disposable_root2 = std::path::PathBuf::from(reply2["disposable_home"].as_str().unwrap())
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(disposable_root2.is_dir());
    f.state.owned.agent_wakes.processes.shutdown();
    assert!(
        !disposable_root2.exists(),
        "disposable root must be removed on kernel shutdown"
    );
}

#[tokio::test]
async fn row1294_validation_and_schema_cover_timeout_and_disposable_home() {
    let f = confinement_fixture(FixtureOptions::default()).await;

    let too_long = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-too-long",
                "confinement": "unconfined",
                "timeout_ms": 1_800_001,
                "argv": ["/bin/true"],
            }),
            &f.task,
        )
        .await
        .expect_err("unconfined timeout_ms > 30m must be refused");
    assert!(too_long.to_string().contains("1800000"), "{too_long}");

    let too_short = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-too-short",
                "confinement": "unconfined",
                "timeout_ms": 500,
                "argv": ["/bin/true"],
            }),
            &f.task,
        )
        .await
        .expect_err("timeout_ms < 1000 must be refused");
    assert!(too_short.to_string().contains("1000"), "{too_short}");

    let confined_disposable = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-confined-disposable",
                "disposable_home": true,
                "argv": ["/bin/true"],
            }),
            &f.task,
        )
        .await
        .expect_err("disposable_home on confined run must be refused");
    assert!(
        confined_disposable.to_string().contains("unconfined"),
        "{confined_disposable}"
    );

    let pid_with_timeout = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-pid-timeout",
                "pid": std::process::id(),
                "timeout_ms": 5_000,
            }),
            &f.task,
        )
        .await
        .expect_err("timeout_ms with pid handover must be refused");
    assert!(
        pid_with_timeout.to_string().contains("argv"),
        "{pid_with_timeout}"
    );

    let specs = crate::transport::runtime_tools::agent_event_tool_specs();
    let process_spec = specs
        .iter()
        .find(|spec| spec.name == "chariox.events.process")
        .expect("chariox.events.process spec should exist");
    assert_eq!(
        process_spec.input_schema["properties"]["timeout_ms"]["type"],
        "integer"
    );
    assert_eq!(
        process_spec.input_schema["properties"]["disposable_home"]["type"],
        "boolean"
    );
}

#[tokio::test]
async fn row1294_leased_worker_refuses_timeout_ms_and_disposable_home() {
    let f = confinement_fixture(FixtureOptions::default()).await;
    let mut leased = f
        .state
        .owned
        .agent_store
        .get_agent(&f.task.agent_id)
        .unwrap();
    leased.set_remote_execution(Some(crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel".into(),
        worker_machine_id: "worker-machine".into(),
        execution_lease_id: "lease-1".into(),
        leased_agent_id: "leased-agent".into(),
        active_worker_provider_run_id: None,
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: None,
        worker_worktree_id: None,
    }));
    f.state.owned.agent_store.write().restore_agent(leased);

    let err = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-leased-timeout",
                "timeout_ms": 5_000,
                "argv": ["/bin/true"],
            }),
            &f.task,
        )
        .await
        .expect_err("timeout_ms on a leased worker must be refused explicitly");
    assert!(err.to_string().contains("leased workers"), "{err}");

    let err_disposable = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-leased-disposable",
                "confinement": "unconfined",
                "disposable_home": true,
                "argv": ["/bin/true"],
            }),
            &f.task,
        )
        .await
        .expect_err("unconfined disposable_home on a leased worker must be refused");
    assert!(
        err_disposable.to_string().contains("leased workers"),
        "{err_disposable}"
    );
}

#[tokio::test]
async fn row1294_process_exiting_before_reload_deadline_is_not_misreported_as_timed_out() {
    let f = confinement_fixture(FixtureOptions::default()).await;
    let reply = f
        .state
        .dispatch_agent_wake_tool(
            Some(&f.run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "row1294-clean-exit-before-deadline",
                "confinement": "unconfined",
                "timeout_ms": 1_000,
                "disposable_home": true,
                "argv": ["/bin/sh", "-c", "sleep 0.4; exit 0"],
            }),
            &f.task,
        )
        .await
        .expect("unconfined process should start");
    let wake_id = reply["wake_id"].as_str().unwrap().to_string();
    let reg_id = reply["registration_id"].as_str().unwrap().to_string();
    let deadline_ms = reply["deadline_ms"].as_u64().unwrap();
    let disposable_root = std::path::PathBuf::from(reply["disposable_home"].as_str().unwrap())
        .parent()
        .unwrap()
        .to_path_buf();
    yield_and_settle(&f.state, &f.task, f.run.id(), vec![reg_id]);

    // Hand over while still running (~0.1s), then wait until after both the child's
    // clean exit (~0.4s) and deadline_ms (1.0s) before re-adopting supervision.
    let transfers = f.state.owned.agent_wakes.processes.hand_over();
    assert_eq!(transfers.len(), 1, "active process must hand over");
    let mut handed_over = Vec::new();
    let mut held_resources = Vec::new();
    for transfer in transfers {
        for pipe in transfer.pipes {
            std::mem::forget(pipe);
        }
        if let Some(resources) = transfer.resources {
            held_resources.push(resources);
        }
        handed_over.push(transfer.handover);
    }
    f.state.owned.agent_wakes.processes.live_clear_for_test();
    while crate::session::unix_epoch_ms() <= deadline_ms + 150 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f.state
        .owned
        .agent_wakes
        .processes
        .clear_stopping_for_test();

    // Supervise must poll the already-exited zombie FIRST and report clean exit_code=0,
    // not timed_out=true.
    f.state
        .adopt_watched_processes(handed_over, crate::session::unix_epoch_ms())
        .expect("adopted process should resume and reap cleanly");
    let (answer, _) = wait_for_wake_answer(&f.state, &f.task, &wake_id).await;
    f.state.owned.agent_wakes.processes.shutdown();
    drop(held_resources);

    assert_eq!(answer["exit_code"], 0, "{answer}");
    assert_ne!(
        answer["timed_out"], true,
        "process that exited cleanly before timeout enforcement must not report timed_out=true: {answer}"
    );
    assert!(
        !disposable_root.exists(),
        "disposable root must still be cleaned up after adopted clean exit"
    );
}
