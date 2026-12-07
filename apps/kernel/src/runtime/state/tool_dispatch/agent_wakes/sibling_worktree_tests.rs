use super::*;
use crate::durable_state::agent_lifecycle::{InboxEvent, Operation};
use crate::runtime::process_resources::{pause_sampling_for_key, ProcessDomain};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Chariox Test",
            "-c",
            "user.email=test@chariox.local",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git command should run");
    assert!(
        output.status.success(),
        "git {:?} in {} failed: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "fixture"]);
}

async fn fixture_at(
    working_directory: &Path,
) -> (
    KernelRuntimeState,
    crate::provider::RuntimeProviderRun,
    AgentTaskExecution,
) {
    use crate::provider::*;
    let mut app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let workspace = working_directory.to_string_lossy().to_string();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            workspace.clone(),
            workspace,
        ))
        .unwrap();
    let mut request =
        LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "test-model")
            .with_agent_id(agent.id())
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo)
            .with_client_interface(ProviderClientInterface::Chariox);
    request.write_access_mode = ProviderWriteAccessMode::Unrestricted;
    let mut run = RuntimeProviderRun::new(
        "sibling-worktree-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "sibling-worktree-watch".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: BTreeMap::new(),
            pty_env_remove: vec![],
            working_directory: Some(working_directory.to_path_buf()),
            structured_endpoint: None,
        },
    );
    let ledger::Outcome::Task(task) = app
        .durable_state_store()
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: "sibling-watch-turn".into(),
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
    (router.runtime_state(), run, task)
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
) -> serde_json::Value {
    let store = &state.owned.durable_state_store;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        state.deliver_process_waits();
        let events: Vec<InboxEvent> = store.agent_inbox(&task.room_id, &task.agent_id, 0).unwrap();
        if let Some(answer) = events.iter().find_map(|event| {
            let answer = &event.payload["public_answer"];
            (answer["wake_id"] == wake_id).then(|| answer.clone())
        }) {
            return answer;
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
async fn watched_process_allows_authorized_sibling_worktree_and_delivers_completion() {
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    let root = crate::test_support::TestTempDir::new("watched-sibling-allow");
    let workspace = root.path().join("workspace");
    init_repo(&workspace);
    let sibling = root.path().join("sibling");
    git(
        &workspace,
        &[
            "worktree",
            "add",
            "-b",
            "sibling",
            sibling.to_str().unwrap(),
        ],
    );
    let nested = sibling.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let third = root.path().join("third");
    git(
        &workspace,
        &["worktree", "add", "-b", "third", third.to_str().unwrap()],
    );

    // Main checkout -> absolute sibling worktree and relative subfolder of sibling worktree.
    let (state, run, task) = fixture_at(&workspace).await;
    let first = state
        .dispatch_agent_wake_tool(
            Some(&run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "sibling-abs",
                "argv": ["/bin/pwd"],
                "cwd": sibling.to_str().unwrap(),
            }),
            &task,
        )
        .await
        .expect("authorized sibling worktree should be accepted");
    let second = state
        .dispatch_agent_wake_tool(
            Some(&run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "sibling-rel-nested",
                "argv": ["/bin/pwd"],
                "cwd": "../sibling/nested",
            }),
            &task,
        )
        .await
        .expect("relative path into authorized sibling worktree subfolder should be accepted");
    let wake1 = first["wake_id"].as_str().unwrap().to_string();
    let wake2 = second["wake_id"].as_str().unwrap().to_string();
    yield_and_settle(
        &state,
        &task,
        run.id(),
        vec![
            first["registration_id"].as_str().unwrap().to_string(),
            second["registration_id"].as_str().unwrap().to_string(),
        ],
    );
    let answer1 = wait_for_wake_answer(&state, &task, &wake1).await;
    let answer2 = wait_for_wake_answer(&state, &task, &wake2).await;
    state.owned.agent_wakes.processes.shutdown();

    assert_eq!(answer1["exit_code"], 0, "{answer1}");
    assert!(
        answer1["output_tail"]
            .as_str()
            .unwrap_or("")
            .contains(sibling.canonicalize().unwrap().to_str().unwrap()),
        "process should run in sibling worktree: {answer1}"
    );
    assert_eq!(answer2["exit_code"], 0, "{answer2}");
    assert!(
        answer2["output_tail"]
            .as_str()
            .unwrap_or("")
            .contains(nested.canonicalize().unwrap().to_str().unwrap()),
        "process should run in sibling nested directory: {answer2}"
    );

    // Linked worktree -> main checkout and another linked worktree.
    let (linked_state, linked_run, linked_task) = fixture_at(&sibling).await;
    let main_watch = linked_state
        .dispatch_agent_wake_tool(
            Some(&linked_run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "from-linked-to-main",
                "argv": ["/bin/pwd"],
                "cwd": workspace.to_str().unwrap(),
            }),
            &linked_task,
        )
        .await
        .expect("linked worktree should be able to watch a process in main checkout");
    let third_watch = linked_state
        .dispatch_agent_wake_tool(
            Some(&linked_run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "from-linked-to-third",
                "argv": ["/bin/pwd"],
                "cwd": third.to_str().unwrap(),
            }),
            &linked_task,
        )
        .await
        .expect("linked worktree should be able to watch a process in another sibling worktree");
    let wake_main = main_watch["wake_id"].as_str().unwrap().to_string();
    let wake_third = third_watch["wake_id"].as_str().unwrap().to_string();
    yield_and_settle(
        &linked_state,
        &linked_task,
        linked_run.id(),
        vec![
            main_watch["registration_id"].as_str().unwrap().to_string(),
            third_watch["registration_id"].as_str().unwrap().to_string(),
        ],
    );
    let main_answer = wait_for_wake_answer(&linked_state, &linked_task, &wake_main).await;
    let third_answer = wait_for_wake_answer(&linked_state, &linked_task, &wake_third).await;
    linked_state.owned.agent_wakes.processes.shutdown();

    assert_eq!(main_answer["exit_code"], 0, "{main_answer}");
    assert!(
        main_answer["output_tail"]
            .as_str()
            .unwrap_or("")
            .contains(workspace.canonicalize().unwrap().to_str().unwrap()),
        "{main_answer}"
    );
    assert_eq!(third_answer["exit_code"], 0, "{third_answer}");
    assert!(
        third_answer["output_tail"]
            .as_str()
            .unwrap_or("")
            .contains(third.canonicalize().unwrap().to_str().unwrap()),
        "{third_answer}"
    );
}

#[tokio::test]
async fn watched_process_refuses_unrelated_directories_with_plain_state_and_next_step() {
    let root = crate::test_support::TestTempDir::new("watched-sibling-refuse");
    let workspace = root.path().join("workspace");
    init_repo(&workspace);
    let unrelated = root.path().join("unrelated");
    std::fs::create_dir_all(&unrelated).unwrap();
    let other_repo = root.path().join("other-repo");
    init_repo(&other_repo);
    let escape = workspace.join("escape");
    std::os::unix::fs::symlink(&other_repo, &escape).unwrap();
    let stale = root.path().join("stale-worktree");
    git(
        &workspace,
        &["worktree", "add", "--detach", stale.to_str().unwrap()],
    );
    std::fs::rename(&stale, root.path().join("moved-worktree")).unwrap();
    init_repo(&stale);
    let forged = root.path().join("forged-worktree");
    std::fs::create_dir_all(&forged).unwrap();
    std::fs::write(
        forged.join(".git"),
        format!("gitdir: {}\n", workspace.join(".git").display()),
    )
    .unwrap();
    let missing = root.path().join("does-not-exist");

    let (state, run, task) = fixture_at(&workspace).await;
    let canonical_workspace = workspace.canonicalize().unwrap();
    let workspace_display = canonical_workspace.display().to_string();
    for (case, directory) in [
        ("plain unrelated", unrelated.clone()),
        ("unrelated repo", other_repo.clone()),
        ("symlink escape", escape.clone()),
        ("stale worktree", stale.clone()),
        ("forged gitdir", forged.clone()),
    ] {
        let error = state
            .dispatch_agent_wake_tool(
                Some(&run),
                "chariox.events.process",
                &serde_json::json!({
                    "label": format!("refuse-{case}"),
                    "argv": ["/bin/pwd"],
                    "cwd": directory.to_str().unwrap(),
                }),
                &task,
            )
            .await
            .expect_err(&format!("{case} must be refused"))
            .to_string();
        assert!(
            error.contains("not a sibling Git worktree of the same repository"),
            "{case}: expected plain state in refusal: {error}"
        );
        assert!(
            error.contains("git worktree list") && error.contains(&workspace_display),
            "{case}: expected actionable next step in refusal: {error}"
        );
        assert!(
            !error.contains("fatal:") && !error.contains("cannot inspect workspace"),
            "{case}: refusal must not leak raw git error text: {error}"
        );
    }

    // Passing a sibling checkout's .git metadata directory must also be refused cleanly.
    let sibling = root.path().join("sibling");
    git(
        &workspace,
        &[
            "worktree",
            "add",
            "-b",
            "sibling",
            sibling.to_str().unwrap(),
        ],
    );
    let (linked_state, linked_run, linked_task) = fixture_at(&sibling).await;
    let git_meta_error = linked_state
        .dispatch_agent_wake_tool(
            Some(&linked_run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "refuse-git-dir",
                "argv": ["/bin/pwd"],
                "cwd": workspace.join(".git").to_str().unwrap(),
            }),
            &linked_task,
        )
        .await
        .expect_err(".git metadata directory must be refused")
        .to_string();
    assert!(
        git_meta_error.contains("not a sibling Git worktree of the same repository")
            && !git_meta_error.contains("fatal:")
            && !git_meta_error.contains("cannot inspect workspace"),
        "{git_meta_error}"
    );

    // Missing directory gives plain state + next step.
    let missing_error = state
        .dispatch_agent_wake_tool(
            Some(&run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "refuse-missing",
                "argv": ["/bin/pwd"],
                "cwd": missing.to_str().unwrap(),
            }),
            &task,
        )
        .await
        .expect_err("missing directory must be refused")
        .to_string();
    assert!(
        missing_error.contains("not an existing directory")
            && missing_error.contains(&workspace_display),
        "{missing_error}"
    );

    // Subfolder-scoped agent cannot escape upward into its parent inside the same checkout.
    let subfolder = workspace.join("sub");
    std::fs::create_dir_all(&subfolder).unwrap();
    let (sub_state, sub_run, sub_task) = fixture_at(&subfolder).await;
    let upward_error = sub_state
        .dispatch_agent_wake_tool(
            Some(&sub_run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "refuse-upward",
                "argv": ["/bin/pwd"],
                "cwd": "..",
            }),
            &sub_task,
        )
        .await
        .expect_err("escaping upward from a subfolder workspace must be refused")
        .to_string();
    assert!(
        upward_error.contains("outside the agent workspace"),
        "{upward_error}"
    );

    // Non-git workspace refuses outside directories without suggesting `git worktree list`.
    let non_git = root.path().join("non-git-workspace");
    std::fs::create_dir_all(&non_git).unwrap();
    let (plain_state, plain_run, plain_task) = fixture_at(&non_git).await;
    let non_git_error = plain_state
        .dispatch_agent_wake_tool(
            Some(&plain_run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "refuse-non-git",
                "argv": ["/bin/pwd"],
                "cwd": unrelated.to_str().unwrap(),
            }),
            &plain_task,
        )
        .await
        .expect_err("unrelated directory outside non-git workspace must be refused")
        .to_string();
    assert!(
        non_git_error.contains("outside the agent workspace")
            && !non_git_error.contains("git worktree list"),
        "{non_git_error}"
    );

    // Leased worker helper shares the same sibling-worktree rule and keeps its refusal wording.
    let leased_allowed =
        super::super::agent_process_watch::leased_process_cwd(&run, sibling.to_str())
            .expect("leased worker should allow an authorized sibling worktree");
    assert_eq!(leased_allowed, sibling.canonicalize().unwrap());
    let leased_refused =
        super::super::agent_process_watch::leased_process_cwd(&run, unrelated.to_str())
            .expect_err("leased worker must refuse an unrelated directory")
            .to_string();
    assert!(
        leased_refused.contains("cwd must be inside the leased workspace")
            && leased_refused.contains("git worktree list"),
        "{leased_refused}"
    );

    // None of the refusals may have created a wake record.
    for (s, t) in [
        (&state, &task),
        (&linked_state, &linked_task),
        (&sub_state, &sub_task),
        (&plain_state, &plain_task),
    ] {
        assert!(
            s.owned
                .durable_state_store
                .agent_wakes(Some(&t.room_id), Some(&t.agent_id))
                .unwrap()
                .is_empty(),
            "refused process watch must not create a wake"
        );
    }
}

#[tokio::test]
async fn watched_process_in_sibling_worktree_survives_hot_reload_and_delivers_completion() {
    crate::test_support::isolated_env_test!();
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    let root = crate::test_support::TestTempDir::new("watched-sibling-reload");
    let workspace = root.path().join("workspace");
    init_repo(&workspace);
    let sibling = root.path().join("sibling");
    git(
        &workspace,
        &[
            "worktree",
            "add",
            "-b",
            "sibling",
            sibling.to_str().unwrap(),
        ],
    );
    let resume = root.path().join("resume");

    let (state, run, task) = fixture_at(&workspace).await;
    let started = state
        .dispatch_agent_wake_tool(
            Some(&run),
            "chariox.events.process",
            &serde_json::json!({
                "label": "sibling-reload",
                "argv": [
                    "sh",
                    "-c",
                    "pwd; while [ ! -f \"$1\" ]; do sleep 0.05; done; echo after-reload; exit 7",
                    "sibling-reload",
                    resume.to_str().unwrap(),
                ],
                "cwd": sibling.to_str().unwrap(),
            }),
            &task,
        )
        .await
        .expect("authorized sibling worktree process should start");
    let wake_id = started["wake_id"].as_str().unwrap().to_string();
    let registration_id = started["registration_id"].as_str().unwrap().to_string();
    yield_and_settle(&state, &task, run.id(), vec![registration_id]);
    // Give the process time to print `pwd` before hot-reload handover.
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Simulate kernel hot-reload handover of the watched process.
    let processes = &state.owned.agent_wakes.processes;
    let mut handed_over = Vec::new();
    let mut sampling_pauses = Vec::new();
    let mut kept_resources: Vec<ProcessDomain> = Vec::new();
    for transfer in processes.hand_over() {
        for pipe in transfer.pipes {
            std::mem::forget(pipe);
        }
        if let Some(resources) = transfer.resources {
            sampling_pauses.push(pause_sampling_for_key(transfer.handover.wake_id_for_test()));
            kept_resources.push(resources);
        }
        handed_over.push(transfer.handover);
    }
    processes.live_clear_for_test();
    tokio::time::sleep(Duration::from_millis(300)).await;
    processes.clear_stopping_for_test();

    assert_eq!(
        handed_over.len(),
        1,
        "running sibling worktree process must be handed over"
    );
    state
        .adopt_watched_processes(handed_over, crate::session::unix_epoch_ms())
        .unwrap();

    // Unblock the process after reload and verify completion arrives with pre- and post-reload output.
    std::fs::write(&resume, "").unwrap();
    let answer = wait_for_wake_answer(&state, &task, &wake_id).await;
    drop(sampling_pauses);
    drop(kept_resources);
    state.owned.agent_wakes.processes.shutdown();

    assert_eq!(answer["exit_code"], 7, "{answer}");
    let tail = answer["output_tail"].as_str().unwrap_or("");
    let canonical_sibling: PathBuf = sibling.canonicalize().unwrap();
    assert!(
        tail.contains(canonical_sibling.to_str().unwrap()) && tail.contains("after-reload"),
        "output from before and after reload should be preserved: {tail:?}"
    );
    assert!(!tail.contains("process_lost"), "{tail:?}");
}
