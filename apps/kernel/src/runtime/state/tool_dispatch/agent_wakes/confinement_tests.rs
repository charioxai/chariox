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
    let mut run = RuntimeProviderRun::new(
        "confinement-test-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "confinement-test".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: BTreeMap::new(),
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
