use super::*;
use crate::durable_state::agent_lifecycle::Operation;

#[test]
fn security_f13_wake_label_strips_terminal_controls() {
    let result =
        label(&serde_json::json!({"label":"safe\u{1b}[2J\u{1b}]0;forged-title\u{7}\u{85}end"}))
            .unwrap();
    assert!(
        !result.chars().any(char::is_control),
        "unsafe label retained: {result:?}"
    );
    assert!(
        !result.contains("forged-title"),
        "OSC payload must not become visible metadata"
    );
}

async fn fixture(
    provider: &str,
    native: bool,
) -> (
    KernelRuntimeState,
    crate::provider::RuntimeProviderRun,
    AgentTaskExecution,
    crate::test_support::TestWorktree,
) {
    use crate::provider::*;
    let worktree = crate::test_support::TestWorktree::new("security-wake-admission");
    let mut app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let mut request =
        LaunchProviderRequest::new(session.id(), provider, provider, "default", "test-model")
            .with_agent_id(agent.id())
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo)
            .with_client_interface(if native {
                ProviderClientInterface::NativeTui
            } else {
                ProviderClientInterface::Chariox
            });
    request.write_access_mode = ProviderWriteAccessMode::Unrestricted;
    let mut run = RuntimeProviderRun::new(
        "security-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "security-wake".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: BTreeMap::new(),
            pty_env_remove: vec![],
            working_directory: Some(worktree.path().to_path_buf()),
            structured_endpoint: None,
        },
    );
    let ledger::Outcome::Task(task) = app
        .durable_state_store()
        .agent_lifecycle(Operation::Begin {
            owner: "owner".into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: "security-turn".into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("task required")
    };
    // Watched processes read the agent's current run from the provider store.
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    (router.runtime_state(), run, task, worktree)
}

#[tokio::test]
async fn security_f10_claude_native_yolo_cannot_launch_without_current_user_approval() {
    let (state, run, task, _worktree) = fixture("claude", true).await;
    let result = state
        .dispatch_agent_wake_tool(
            Some(&run),
            "chariox.events.process",
            &serde_json::json!({"label":"approval-test", "argv":["/bin/sleep","0.1"]}),
            &task,
        )
        .await;
    state.owned.agent_wakes.processes.shutdown();
    assert!(
        result.is_err(),
        "launch-time bypass is insufficient without live approval: {result:?}"
    );
    assert!(
        state
            .owned
            .durable_state_store
            .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
            .unwrap()
            .is_empty(),
        "denied calls must not create a launch intent"
    );
}
#[tokio::test]
async fn review_r1_control_arguments_are_refused_before_launch() {
    let (state, run, task, _worktree) = fixture("codex", false).await;
    for argument in ["safe\u{1b}[31mready", "line\nnext", "safe\u{85}"] {
        let result = state
            .dispatch_agent_wake_tool(
                Some(&run),
                "chariox.events.process",
                &serde_json::json!({"label":"safe", "argv":["/bin/echo", argument]}),
                &task,
            )
            .await;
        state.owned.agent_wakes.processes.shutdown();
        assert!(
            result.is_err(),
            "MP-11 R1: differing display/execution must be refused: {result:?}"
        );
    }
    assert!(state
        .owned
        .durable_state_store
        .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
        .unwrap()
        .is_empty());
}
#[tokio::test]
async fn review_r1_changed_argv_cannot_reuse_an_approval() {
    let (state, run, task, worktree) = fixture("codex", false).await;
    let mut wake = new_wake(
        &task,
        "process",
        "approved echo".into(),
        crate::session::unix_epoch_ms(),
    );
    wake.command = vec!["/bin/echo".into(), "two words".into(), "".into()];
    let result = state
        .start_agent_process(
            wake,
            vec!["/bin/echo".into(), "different".into()],
            worktree.path().to_path_buf(),
            &task.task_id,
            &task.prompt_id,
            &run,
        )
        .await;
    state.owned.agent_wakes.processes.shutdown();
    assert!(
        result.is_err(),
        "MP-11 R1: a changed vector requires fresh approval"
    );
    assert!(state
        .owned
        .durable_state_store
        .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn review_r1_safe_argument_boundaries_survive_metadata_retention() {
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    let (state, run, task, _worktree) = fixture("codex", false).await;
    let argv = vec!["/bin/echo", "two words", "", "quote\"and\\slash"];
    let result = state.dispatch_agent_wake_tool(Some(&run), "chariox.events.process",
            &serde_json::json!({"label":"safe\u{1b}[2Jlabel", "argv":argv, "match_text":"\u{1b}[31mready\u{85}"}), &task).await;
    state.owned.agent_wakes.processes.shutdown();
    result.unwrap();
    let wake = state
        .owned
        .durable_state_store
        .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
        .unwrap()
        .remove(0);
    assert_eq!(wake.command, argv);
    assert!(!wake.label.chars().any(char::is_control));
    assert_eq!(wake.match_text.as_deref(), Some("ready"));
    let shown = serde_json::to_string(&wake.command).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&shown).unwrap(),
        wake.command
    );
}

#[tokio::test]
async fn process_wake_without_active_run_uses_plain_build_access_wording() {
    let (state, _run, task, _worktree) = fixture("codex", false).await;
    let refused = state
        .dispatch_agent_wake_tool(
            None,
            "chariox.events.process",
            &serde_json::json!({"label":"inactive", "argv":["/bin/true"]}),
            &task,
        )
        .await
        .unwrap_err()
        .to_string();
    state.owned.agent_wakes.processes.shutdown();
    assert!(
        refused.contains("This Room cannot run this command")
            && refused.contains("active Build turn")
            && refused.contains("Build access"),
        "unexpected refusal: {refused}"
    );
    assert!(
        !refused.contains("watched processes")
            && !refused.contains("active unrestricted build agent"),
        "internal wording leaked: {refused}"
    );
}
