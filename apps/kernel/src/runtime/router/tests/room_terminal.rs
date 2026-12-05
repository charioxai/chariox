//! Room terminals through the real router: the owner-only gate and the
//! one-driver rule between the user and two Room agents.

use super::*;
use crate::local::{RoomTerminalOperation, RoomTerminalRequest, RoomTerminalResult};
use crate::room_terminal::{RoomTerminalDriver, RoomTerminalInputResult, RoomTerminalSummary};
use base64::Engine as _;

fn run<F: std::future::Future<Output = ()> + 'static>(name: &str, test: fn() -> F) {
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(64 * 1024 * 1024)
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(test());
        })
        .expect("test thread")
        .join()
        .expect("test thread should not panic");
}

async fn command_request(
    router: &CommandRouter,
    user_id: &str,
    session_id: &str,
    operation: crate::local::RunCommandOperation,
) -> Result<crate::local::RunCommandResult, DaemonError> {
    command_request_on_target(
        router,
        user_id,
        crate::local::CommandTarget::RoomWorkspace {
            session_id: session_id.to_string(),
        },
        operation,
    )
    .await
}

async fn command_request_on_target(
    router: &CommandRouter,
    user_id: &str,
    target: crate::local::CommandTarget,
    operation: crate::local::RunCommandOperation,
) -> Result<crate::local::RunCommandResult, DaemonError> {
    let request = LocalDaemonRequest::RunCommand(crate::local::RunCommandRequest {
        target,
        acting_agent: None,
        operation,
    });
    let command = remote_command_for_request(&request, Some(user_id));
    match router.dispatch(command, request).await? {
        LocalDaemonResponse::RunCommand { result } => Ok(result),
        other => panic!("unexpected command response {other:?}"),
    }
}

async fn terminal_request(
    router: &CommandRouter,
    user_id: &str,
    session_id: &str,
    acting_agent: Option<&str>,
    operation: RoomTerminalOperation,
) -> Result<RoomTerminalResult, DaemonError> {
    terminal_request_hosted(router, user_id, session_id, acting_agent, None, operation).await
}

async fn terminal_request_hosted(
    router: &CommandRouter,
    user_id: &str,
    session_id: &str,
    acting_agent: Option<&str>,
    host_agent: Option<&str>,
    operation: RoomTerminalOperation,
) -> Result<RoomTerminalResult, DaemonError> {
    let request = LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
        session_id: session_id.to_string(),
        acting_agent: acting_agent.map(str::to_string),
        host_agent: host_agent.map(str::to_string),
        operation,
    });
    dispatch_terminal_request(
        router,
        remote_command_for_request(&request, Some(user_id)),
        request,
    )
    .await
}

async fn dispatch_terminal_request(
    router: &CommandRouter,
    command: KernelCommand,
    request: LocalDaemonRequest,
) -> Result<RoomTerminalResult, DaemonError> {
    match router.dispatch(command, request).await? {
        LocalDaemonResponse::RoomTerminal { result } => Ok(result),
        other => panic!("unexpected response: {other:?}"),
    }
}

async fn type_text(
    router: &CommandRouter,
    session_id: &str,
    terminal_id: &str,
    acting_agent: Option<&str>,
    text: &str,
) -> RoomTerminalInputResult {
    match terminal_request(
        router,
        DEFAULT_LOCAL_USER_ID,
        session_id,
        acting_agent,
        RoomTerminalOperation::Input {
            terminal_id: terminal_id.to_string(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(text),
        },
    )
    .await
    .expect("input is admitted or refused")
    {
        RoomTerminalResult::Input { input } => input,
        other => panic!("unexpected result: {other:?}"),
    }
}

async fn list(router: &CommandRouter, session_id: &str) -> Vec<RoomTerminalSummary> {
    match terminal_request(
        router,
        DEFAULT_LOCAL_USER_ID,
        session_id,
        None,
        RoomTerminalOperation::List,
    )
    .await
    .expect("list")
    {
        RoomTerminalResult::Listed { terminals, .. } => terminals,
        other => panic!("unexpected result: {other:?}"),
    }
}

async fn until_driver(router: &CommandRouter, session_id: &str, expected: RoomTerminalDriver) {
    for _ in 0..200 {
        if list(router, session_id).await[0].driver == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("driver never became {expected:?}");
}

#[test]
fn only_the_room_owner_reaches_terminals_and_drivers_do_not_collide() {
    run("room-terminal-router", || async {
        let worktree = crate::test_support::TestWorktree::new("room_terminal_router");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon boots");
        let session = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .expect("session");
        let session_id = session.id().to_string();
        let (_, invite) = app
            .sessions_mut()
            .create_session_invite(
                &session_id,
                "invite-member".to_string(),
                DEFAULT_LOCAL_USER_ID.to_string(),
                None,
                Some(1),
                crate::session::CollaborationLevel::Private,
            )
            .expect("invite");
        app.sessions_mut()
            .join_session_invite(&session_id, invite.invite_id(), "member".to_string(), 1)
            .expect("member joins");
        let agent_a = spawn_test_agent(&mut app, &session_id, "agent-a", "dev-stub");
        let agent_b = spawn_test_agent(&mut app, &session_id, "agent-b", "dev-stub");
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

        let opened = terminal_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &session_id,
            None,
            RoomTerminalOperation::Open {
                cols: 100,
                rows: 30,
                title: None,
                command: None,
                stdin: None,
            },
        )
        .await
        .expect("the owner opens a terminal");
        let RoomTerminalResult::Opened { terminal } = opened else {
            panic!("unexpected result");
        };
        let id = terminal.terminal_id;
        assert_eq!(
            terminal.working_directory,
            worktree.path().display().to_string()
        );

        // TERM-NO-OTHER-MEMBERS: an invited member is refused by the protocol.
        for operation in [
            RoomTerminalOperation::List,
            RoomTerminalOperation::Snapshot {
                terminal_id: id.clone(),
            },
            RoomTerminalOperation::Input {
                terminal_id: id.clone(),
                data_base64: base64::engine::general_purpose::STANDARD.encode("id\r"),
            },
            RoomTerminalOperation::Close {
                terminal_id: id.clone(),
            },
        ] {
            let refused = terminal_request(&router, "member", &session_id, None, operation)
                .await
                .expect_err("a member is refused");
            assert!(
                matches!(refused, DaemonError::OwnershipAccessDenied { .. }),
                "{refused:?}"
            );
        }
        // A stranger never gets past Room membership.
        let stranger = terminal_request(
            &router,
            "stranger",
            &session_id,
            None,
            RoomTerminalOperation::List,
        )
        .await
        .expect_err("a stranger is refused");
        assert!(
            matches!(stranger, DaemonError::SessionAccessDenied { .. }),
            "{stranger:?}"
        );
        assert_eq!(list(&router, &session_id).await.len(), 1);

        // Only Room agents can be typed as.
        let unknown = terminal_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &session_id,
            Some("no-such-agent"),
            RoomTerminalOperation::List,
        )
        .await
        .expect_err("unknown agent");
        assert!(unknown.to_string().contains("no agent"), "{unknown}");

        // TERM-DRIVER-LOCK: A starts a program; B is refused, the user is not.
        // A login shell that is still running its profile owns the foreground.
        until_driver(&router, &session_id, RoomTerminalDriver::Free).await;
        let a = Some(agent_a.id());
        let b = Some(agent_b.id());
        assert!(
            type_text(
                &router,
                &session_id,
                &id,
                a,
                "sh -c 'echo terminal-ready-$((6*7)); exec cat'\r",
            )
            .await
            .accepted
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let result = terminal_request(
                &router,
                DEFAULT_LOCAL_USER_ID,
                &session_id,
                a,
                RoomTerminalOperation::Snapshot {
                    terminal_id: id.clone(),
                },
            )
            .await
            .expect("read terminal");
            let RoomTerminalResult::Snapshot { snapshot } = result else {
                panic!("unexpected terminal result: {result:?}");
            };
            if snapshot.screen_text.contains("terminal-ready-42") {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "cat did not start");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        until_driver(
            &router,
            &session_id,
            RoomTerminalDriver::Busy {
                driven_by: crate::room_terminal::TerminalActor::Agent(agent_a.id().to_string()),
            },
        )
        .await;
        let refused = type_text(&router, &session_id, &id, b, "echo intruder\r").await;
        assert!(!refused.accepted);
        assert_eq!(
            refused.refusal,
            Some(format!("busy (driven by {})", agent_a.id()))
        );
        assert!(
            type_text(&router, &session_id, &id, None, "from-the-user\r")
                .await
                .accepted
        );
        assert!(
            type_text(&router, &session_id, &id, a, "\u{4}")
                .await
                .accepted
        );
        until_driver(&router, &session_id, RoomTerminalDriver::Free).await;
        assert!(
            type_text(&router, &session_id, &id, b, "echo b-now\r")
                .await
                .accepted
        );

        // The user used the tab: an agent cannot close it, the user can.
        let refused_close = terminal_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &session_id,
            b,
            RoomTerminalOperation::Close {
                terminal_id: id.clone(),
            },
        )
        .await
        .expect_err("an agent cannot close a used tab");
        assert!(refused_close
            .to_string()
            .contains("only the user can close it"));
        terminal_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &session_id,
            None,
            RoomTerminalOperation::Close {
                terminal_id: id.clone(),
            },
        )
        .await
        .expect("the user closes it");
        assert!(list(&router, &session_id).await.is_empty());
    });
}

#[test]
fn a_host_agent_must_belong_to_the_authorized_room() {
    run("room-terminal-host-agent", || async {
        let room_a = crate::test_support::TestWorktree::new("room_terminal_host_a");
        let room_b = crate::test_support::TestWorktree::new("room_terminal_host_b");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon boots");
        let session_a = app
            .sessions_mut()
            .create_session(room_a.session_request())
            .expect("session a")
            .id()
            .to_string();
        let session_b = app
            .sessions_mut()
            .create_session(room_b.session_request())
            .expect("session b")
            .id()
            .to_string();
        let agent_b = spawn_test_agent(&mut app, &session_b, "agent-b", "dev-stub");
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

        let refused = terminal_request_hosted(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &session_a,
            None,
            Some(agent_b.id()),
            RoomTerminalOperation::List,
        )
        .await
        .expect_err("a host agent from another Room is refused");
        assert!(refused.to_string().contains("no agent"), "{refused}");
    });
}

#[test]
fn an_agent_made_by_another_member_is_not_the_owners_acting_or_host_agent() {
    run("room-terminal-member-agent", || async {
        let worktree = crate::test_support::TestWorktree::new("room_terminal_member_agent");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon boots");
        let session_id = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .expect("session")
            .id()
            .to_string();
        let member_agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(&session_id, "dev-stub").with_owner_user_id("room-member"),
            )
            .expect("member agent");
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

        for (acting, host) in [
            (Some(member_agent.id()), None),
            (None, Some(member_agent.id())),
        ] {
            let refused = terminal_request_hosted(
                &router,
                DEFAULT_LOCAL_USER_ID,
                &session_id,
                acting,
                host,
                RoomTerminalOperation::List,
            )
            .await
            .expect_err("another member's agent is not the owner's");
            assert!(
                refused
                    .to_string()
                    .contains("does not act for the Room owner"),
                "{refused}"
            );
        }
    });
}

#[test]
fn the_enrolled_owner_of_a_legacy_local_room_keeps_its_terminals() {
    run("room-terminal-enrolled-owner", || async {
        let worktree = crate::test_support::TestWorktree::new("room_terminal_enrolled");
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "enrolled-user".to_string(),
            ..Default::default()
        });
        let app = DaemonApp::bootstrap(config).expect("daemon boots");
        let session_id = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .expect("session")
            .id()
            .to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

        let request = LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
            session_id: session_id.clone(),
            acting_agent: None,
            host_agent: None,
            operation: RoomTerminalOperation::List,
        });
        let caller = KernelCaller {
            caller_id: "terminal".to_string(),
            caller_kind: KernelCallerKind::LocalClient,
            user_id: Some("enrolled-user".to_string()),
            connection_class: Some(crate::local::KernelConnectionClass::Terminal),
            ..Default::default()
        };
        let command = KernelCommand::from_local_request_with_caller(
            "enrolled-terminal",
            KernelCommandSource::LocalIpc,
            caller.clone(),
            None,
            None,
            &request,
        );
        let result = dispatch_terminal_request(&router, command, request)
            .await
            .expect("the enrolled owner of its local Room uses terminals");
        assert!(matches!(result, RoomTerminalResult::Listed { .. }));
        let request =
            LocalDaemonRequest::StopSessionProcesses(crate::local::StopSessionProcessesRequest {
                session_id: session_id.clone(),
                target: crate::runtime::process_resources::ProcessControlTarget::Process {
                    process_id: "ended-process".into(),
                },
            });
        let command = KernelCommand::from_local_request_with_caller(
            "enrolled-process-stop",
            KernelCommandSource::LocalIpc,
            caller,
            None,
            None,
            &request,
        );
        let error = router
            .dispatch(command, request)
            .await
            .expect_err("an ended target is refused after ownership authorization");
        assert!(
            matches!(
                error,
                DaemonError::LocalTransport {
                    operation: "stop session process",
                    ..
                }
            ),
            "the enrolled owner must reach target validation: {error}"
        );
    });
}

#[test]
fn room_exec_uses_exactly_the_room_terminal_owner_gate() {
    run("room-exec-router", || async {
        let worktree = crate::test_support::TestWorktree::new("room_exec_router");
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let session = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .unwrap();
        let room = session.id().to_string();
        let (_, invite) = app
            .sessions_mut()
            .create_session_invite(
                &room,
                "invite-member".to_string(),
                DEFAULT_LOCAL_USER_ID.to_string(),
                None,
                Some(1),
                crate::session::CollaborationLevel::Private,
            )
            .unwrap();
        app.sessions_mut()
            .join_session_invite(&room, invite.invite_id(), "member".to_string(), 1)
            .unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        use crate::local::{RunCommandOperation, RunCommandResult};
        let operation = RunCommandOperation::ExecOpen {
            command: vec!["/bin/cat".to_string()],
            directory: None,
            timeout_ms: None,
            deadline_unix_ms: None,
            stdin_file: None,
        };
        assert!(
            command_request(&router, "member", &room, operation.clone())
                .await
                .is_err(),
            "membership alone grants neither terminal nor exec access"
        );
        let result = command_request(&router, DEFAULT_LOCAL_USER_ID, &room, operation)
            .await
            .unwrap();
        let RunCommandResult::ExecOpened { exec_id } = result else {
            panic!("expected exec ID");
        };
        let listed = command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            RunCommandOperation::ExecList,
        )
        .await
        .unwrap();
        let RunCommandResult::ExecListed { execs } = listed else {
            panic!("expected exec list");
        };
        assert_eq!(execs.len(), 1);
        assert_eq!(execs[0].exec_id, exec_id);
        for operation in [
            RunCommandOperation::ExecList,
            RunCommandOperation::ExecWrite {
                exec_id: exec_id.clone(),
                offset: 0,
                data_base64: "YQ==".to_string(),
            },
            RunCommandOperation::ExecStdinClose {
                exec_id: exec_id.clone(),
                offset: 0,
            },
            RunCommandOperation::ExecRead {
                exec_id: exec_id.clone(),
                after_cursor: 0,
                wait_ms: 0,
            },
            RunCommandOperation::ExecCancel {
                exec_id: exec_id.clone(),
            },
            RunCommandOperation::ExecClose {
                exec_id: exec_id.clone(),
            },
        ] {
            assert!(command_request(&router, "member", &room, operation)
                .await
                .is_err());
        }
        command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            RunCommandOperation::ExecClose { exec_id },
        )
        .await
        .unwrap();
    });
}

// A one-shot `GetSessionState` carries the process rows the live feed shows.
#[test]
fn a_one_shot_machine_resources_read_lists_the_rooms_processes() {
    run("room-state-processes", || async {
        let worktree = crate::test_support::TestWorktree::new("room_state_processes");
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon boots");
        let session_id = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .expect("session")
            .id()
            .to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let opened = terminal_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &session_id,
            None,
            RoomTerminalOperation::Open {
                cols: 80,
                rows: 24,
                title: None,
                command: Some(vec!["/bin/sleep".into(), "8897".into()]),
                stdin: None,
            },
        )
        .await
        .expect("the owner opens a terminal");
        let RoomTerminalResult::Opened { terminal } = opened else {
            panic!("unexpected result");
        };
        let rows = || async {
            let request = LocalDaemonRequest::GetMachineRoomResources(
                crate::local::GetMachineRoomResourcesRequest {
                    session_id: session_id.clone(),
                },
            );
            let response = router
                .dispatch(
                    remote_command_for_request(&request, Some(DEFAULT_LOCAL_USER_ID)),
                    request,
                )
                .await
                .expect("one-shot Room resources");
            serde_json::to_value(response).unwrap()["MachineRoomResources"]["processes"].clone()
        };
        let mut found = serde_json::Value::Null;
        for _ in 0..100 {
            found = rows().await;
            if found.as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["command"].as_str().is_some_and(|c| c.contains("sleep")))
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        terminal_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &session_id,
            None,
            RoomTerminalOperation::Close {
                terminal_id: terminal.terminal_id.clone(),
            },
        )
        .await
        .expect("the owner closes it");
        let row = found
            .as_array()
            .and_then(|rows| rows.first())
            .unwrap_or_else(|| panic!("the one-shot Room resources list no process: {found}"));
        assert_eq!(row["owner"]["kind"], "terminal");
        assert_eq!(row["owner"]["id"], terminal.terminal_id.as_str());
    });
}

/// MP-08 / MP-09 / MP-10 / MP-11: a job an agent's Room terminal detached
/// before its command returned ends with the agent's deletion,
/// whether the ended terminal is still listed or the agent already closed it.
async fn agent_deletion_ends_a_detached_terminal_job(close_first: bool, name: &str) {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon boots");
    let session = app
        .sessions_mut()
        .create_session(worktree.session_request())
        .expect("session");
    let session_id = session.id().to_string();
    let agent = spawn_test_agent(&mut app, &session_id, "terminal-agent", "dev-stub");
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let pid_file = worktree.path().join("detached.pid");
    let script = format!(
        "{} </dev/null >/dev/null 2>&1 &",
        crate::test_support::detached_job(&format!("'{}'", pid_file.display()), 8897)
    );
    let RoomTerminalResult::Opened { terminal } = terminal_request(
        &router,
        DEFAULT_LOCAL_USER_ID,
        &session_id,
        Some(agent.id()),
        RoomTerminalOperation::Open {
            cols: 100,
            rows: 30,
            title: None,
            command: Some(vec!["/bin/sh".into(), "-c".into(), script]),
            stdin: None,
        },
    )
    .await
    .expect("the agent opens a terminal") else {
        panic!("unexpected result");
    };
    let read_job = || {
        std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok())
            .filter(|pid| *pid > 1)
    };
    let mut ended = false;
    for _ in 0..200 {
        ended = list(&router, &session_id).await.iter().any(|row| {
            matches!(
                row.status,
                crate::room_terminal::RoomTerminalStatus::Ended { .. }
            )
        });
        if ended && read_job().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let job = read_job();
    let cleanup = || {
        if let Some(pid) = job {
            // SAFETY: the positive PID of the job this test started; never a group.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    };
    if !ended || job.is_none() {
        cleanup();
        panic!("the terminal did not end with a detached job (ended: {ended})");
    }
    // Past the grace in which a job still detaching may leave the session.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let job = job.unwrap();
    if !crate::test_support::process_alive(job) {
        panic!("the detached job did not outlive its command");
    }
    if close_first {
        terminal_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &session_id,
            Some(agent.id()),
            RoomTerminalOperation::Close {
                terminal_id: terminal.terminal_id.clone(),
            },
        )
        .await
        .expect("the agent closes its ended terminal");
    }
    let (label, request) = (
        "agent-destroy",
        LocalDaemonRequest::DestroyAgent(crate::local::DestroyAgentRequest {
            session_id: session_id.clone(),
            agent_id: agent.id().to_string(),
        }),
    );
    let command = KernelCommand::from_local_request(label, None, None, &request);
    let ended_agent = router.dispatch(command, request).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while crate::test_support::process_alive(job) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let survived = crate::test_support::process_alive(job);
    cleanup();
    ended_agent.expect("the agent goes away");
    assert!(
        !survived,
        "the agent's detached terminal job kept running after deletion (terminal closed: {close_first})"
    );
}

#[test]
fn deleting_an_agent_ends_the_detached_job_of_its_ended_terminal() {
    run("delete-terminal-job-listed", || {
        agent_deletion_ends_a_detached_terminal_job(false, "delete_terminal_job_listed")
    });
}

#[test]
fn deleting_an_agent_ends_the_detached_job_of_its_closed_terminal() {
    run("delete-terminal-job-closed", || {
        agent_deletion_ends_a_detached_terminal_job(true, "delete_terminal_job_closed")
    });
}

#[test]
fn kernel_commands_stream_target_stdin_files_without_inline_limits() {
    run("kernel-command-file", || async {
        use crate::local::{CommandTarget, RunCommandOperation as Op, RunCommandResult as Result};
        let worktree = crate::test_support::TestWorktree::new("kernel_command_file");
        let bytes: Vec<u8> = (0..131_073).map(|n| (n % 256) as u8).collect();
        std::fs::write(worktree.path().join("input.bin"), &bytes).unwrap();
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "stdin-owner".into(),
            ..Default::default()
        });
        let app = DaemonApp::bootstrap(config).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let opened = command_request_on_target(
            &router,
            "stdin-owner",
            CommandTarget::Kernel,
            Op::ExecOpen {
                command: vec!["/bin/cat".into()],
                directory: Some(worktree.path().display().to_string()),
                timeout_ms: Some(5_000),
                deadline_unix_ms: None,
                stdin_file: Some("input.bin".into()),
            },
        )
        .await
        .unwrap();
        let Result::ExecOpened { exec_id } = opened else {
            panic!("expected exec ID")
        };
        let extra = command_request_on_target(
            &router,
            "stdin-owner",
            CommandTarget::Kernel,
            Op::ExecWrite {
                exec_id: exec_id.clone(),
                offset: 0,
                data_base64: "YQ==".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(extra, DaemonError::MachineRequest { ref code, .. } if code == "exec_stdin_file")
        );
        // The CLI still closes its inline input at zero; this must not cut off the target file.
        command_request_on_target(
            &router,
            "stdin-owner",
            CommandTarget::Kernel,
            Op::ExecStdinClose {
                exec_id: exec_id.clone(),
                offset: 0,
            },
        )
        .await
        .unwrap();
        let mut cursor = 0;
        let mut output = Vec::new();
        let outcome = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let page = command_request_on_target(
                    &router,
                    "stdin-owner",
                    CommandTarget::Kernel,
                    Op::ExecRead {
                        exec_id: exec_id.clone(),
                        after_cursor: cursor,
                        wait_ms: 100,
                    },
                )
                .await
                .unwrap();
                let Result::ExecOutput { output: page } = page else {
                    panic!("expected output")
                };
                for chunk in page.chunks {
                    assert_eq!(chunk.stream, crate::room_exec::ExecStream::Stdout);
                    output.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(chunk.data_base64)
                            .unwrap(),
                    );
                }
                cursor = page.next_cursor;
                if let Some(outcome) = page.outcome {
                    break outcome;
                }
            }
        })
        .await
        .expect("file command finishes");
        command_request_on_target(
            &router,
            "stdin-owner",
            CommandTarget::Kernel,
            Op::ExecClose { exec_id },
        )
        .await
        .unwrap();
        assert_eq!(outcome, crate::room_exec::ExecOutcome::Exited { code: 0 });
        assert_eq!(output.len(), bytes.len());
        use sha2::{Digest, Sha256};
        assert_eq!(Sha256::digest(output), Sha256::digest(bytes));
    });
}

#[test]
fn kernel_stdin_files_keep_owner_target_and_regular_file_checks() {
    run("kernel-command-file-gates", || async {
        use crate::local::{CommandTarget, RunCommandOperation as Op};
        let worktree = crate::test_support::TestWorktree::new("kernel_command_file_gates");
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "stdin-owner".into(),
            ..Default::default()
        });
        let app = DaemonApp::bootstrap(config).unwrap();
        let room = app
            .sessions_mut()
            .create_session(worktree.session_request().with_owner_user_id("stdin-owner"))
            .unwrap()
            .id()
            .to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let opening = |path: &str| Op::ExecOpen {
            command: vec!["/bin/cat".into()],
            directory: Some(worktree.path().display().to_string()),
            timeout_ms: Some(5_000),
            deadline_unix_ms: None,
            stdin_file: Some(path.into()),
        };
        // Authorization precedes any path probe, including a path that does not exist.
        let denied = command_request_on_target(
            &router,
            "stranger",
            CommandTarget::Kernel,
            opening("missing.bin"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(denied, DaemonError::MachineRequest { ref code, .. } if code == "exec_access_denied")
        );
        for path in ["missing.bin", "."] {
            let refused = command_request_on_target(
                &router,
                "stdin-owner",
                CommandTarget::Kernel,
                opening(path),
            )
            .await
            .unwrap_err();
            assert!(refused.to_string().contains("stdin file"), "{refused}");
        }
        let placed = command_request_on_target(
            &router,
            "stdin-owner",
            CommandTarget::Kernel,
            Op::ExecPlace {
                exec_id: "target-file".into(),
                kernel: "other".into(),
                directory: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(placed, DaemonError::MachineRequest { ref code, .. } if code == "exec_invalid_target"),
            "a kernel file cannot become another kernel's stdin"
        );
        let refused = command_request_on_target(
            &router,
            "stdin-owner",
            CommandTarget::RoomWorkspace { session_id: room },
            opening("missing.bin"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(refused, DaemonError::MachineRequest { ref code, .. } if code == "exec_invalid_target")
        );
    });
}

#[test]
fn start_now_runs_memory_held_exec_open_job_through_run_command() {
    run("start-now-exec-open-job", || async {
        use crate::local::{JobNeeds, RunCommandOperation as Op, RunCommandResult as Res};
        use crate::room_exec::{ExecOutcome, ExecState, ExecStream};
        use base64::Engine as _;

        let worktree = crate::test_support::TestWorktree::new("start_now_exec_open_job");
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon boots");
        let room = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .expect("room creates")
            .id()
            .to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

        let Res::ExecOpened { exec_id } = command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecOpenJob {
                command: vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "echo started-523; echo done-523".into(),
                ],
                needs: JobNeeds {
                    memory_gib: Some(4096),
                    cpus: None,
                },
            },
        )
        .await
        .unwrap() else {
            panic!("expected exec_opened");
        };

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let Res::ExecListed { execs } =
                    command_request(&router, DEFAULT_LOCAL_USER_ID, &room, Op::ExecList)
                        .await
                        .unwrap()
                else {
                    panic!("expected exec_listed");
                };
                if execs.iter().any(|exec| {
                    exec.exec_id == exec_id && matches!(exec.state, ExecState::Queued { .. })
                }) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("exec_open_job with 4096 GiB must queue for memory");

        command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecStartNow {
                exec_id: exec_id.clone(),
            },
        )
        .await
        .unwrap();

        let collected = tokio::time::timeout(Duration::from_secs(5), async {
            let mut cursor = 0;
            let mut stdout = Vec::new();
            loop {
                let Res::ExecOutput { output } = command_request(
                    &router,
                    DEFAULT_LOCAL_USER_ID,
                    &room,
                    Op::ExecRead {
                        exec_id: exec_id.clone(),
                        after_cursor: cursor,
                        wait_ms: 250,
                    },
                )
                .await
                .unwrap() else {
                    panic!("expected exec_output");
                };
                cursor = output.next_cursor;
                for chunk in output.chunks {
                    if chunk.stream == ExecStream::Stdout {
                        stdout.extend(
                            base64::engine::general_purpose::STANDARD
                                .decode(&chunk.data_base64)
                                .unwrap(),
                        );
                    }
                }
                if let Some(outcome) = output.outcome {
                    break (stdout, outcome);
                }
            }
        })
        .await;
        if collected.is_err() {
            let listed = command_request(&router, DEFAULT_LOCAL_USER_ID, &room, Op::ExecList)
                .await
                .unwrap();
            let _ = command_request(
                &router,
                DEFAULT_LOCAL_USER_ID,
                &room,
                Op::ExecClose {
                    exec_id: exec_id.clone(),
                },
            )
            .await;
            panic!("exec_start_now left exec_open_job stuck: {listed:?}");
        }
        let (stdout, outcome) = collected.unwrap();
        assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
        assert_eq!(String::from_utf8_lossy(&stdout), "started-523\ndone-523\n");

        let Res::ExecListed { execs } =
            command_request(&router, DEFAULT_LOCAL_USER_ID, &room, Op::ExecList)
                .await
                .unwrap()
        else {
            panic!("expected exec_listed");
        };
        assert!(execs
            .iter()
            .any(|exec| exec.exec_id == exec_id && exec.state == ExecState::Finished));
        command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecClose { exec_id },
        )
        .await
        .unwrap();

        // Confirm the 4096 GiB reservation was released so a normal job runs immediately.
        let Res::ExecOpened { exec_id: second } = command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecOpenJob {
                command: vec!["/bin/sh".into(), "-c".into(), "echo second-523".into()],
                needs: JobNeeds {
                    memory_gib: Some(1),
                    cpus: None,
                },
            },
        )
        .await
        .unwrap() else {
            panic!("expected exec_opened");
        };
        let (stdout, outcome) = tokio::time::timeout(Duration::from_secs(5), async {
            let mut cursor = 0;
            let mut stdout = Vec::new();
            loop {
                let Res::ExecOutput { output } = command_request(
                    &router,
                    DEFAULT_LOCAL_USER_ID,
                    &room,
                    Op::ExecRead {
                        exec_id: second.clone(),
                        after_cursor: cursor,
                        wait_ms: 250,
                    },
                )
                .await
                .unwrap() else {
                    panic!("expected exec_output");
                };
                cursor = output.next_cursor;
                for chunk in output.chunks {
                    if chunk.stream == ExecStream::Stdout {
                        stdout.extend(
                            base64::engine::general_purpose::STANDARD
                                .decode(&chunk.data_base64)
                                .unwrap(),
                        );
                    }
                }
                if let Some(outcome) = output.outcome {
                    break (stdout, outcome);
                }
            }
        })
        .await
        .expect("second job must not be blocked by the finished first job");
        assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
        assert_eq!(String::from_utf8_lossy(&stdout), "second-523\n");
        command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecClose { exec_id: second },
        )
        .await
        .unwrap();
    });
}

#[test]
fn direct_immediate_and_enveloped_exec_open_job_through_run_command() {
    run("direct-and-enveloped-exec-open-job", || async {
        use crate::local::{JobNeeds, RunCommandOperation as Op, RunCommandResult as Res};
        use crate::room_exec::{ExecOutcome, ExecState, ExecStream};
        use base64::Engine as _;

        let worktree = crate::test_support::TestWorktree::new("direct_enveloped_exec_open_job");
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon boots");
        let room = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .expect("room creates")
            .id()
            .to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);

        // 1) Direct non-queued ExecOpenJob polled ONLY via ExecList finishes without ExecRead/ExecStdinClose.
        let Res::ExecOpened { exec_id: direct_id } = command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecOpenJob {
                command: vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "echo direct-immediate-523".into(),
                ],
                needs: JobNeeds {
                    memory_gib: Some(1),
                    cpus: None,
                },
            },
        )
        .await
        .unwrap() else {
            panic!("expected exec_opened");
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let Res::ExecListed { execs } =
                    command_request(&router, DEFAULT_LOCAL_USER_ID, &room, Op::ExecList)
                        .await
                        .unwrap()
                else {
                    panic!("expected exec_listed");
                };
                if execs
                    .iter()
                    .any(|exec| exec.exec_id == direct_id && exec.state == ExecState::Finished)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("direct immediate exec_open_job must finish without ExecRead or ExecStdinClose");
        let Res::ExecOutput { output } = command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecRead {
                exec_id: direct_id.clone(),
                after_cursor: 0,
                wait_ms: 250,
            },
        )
        .await
        .unwrap() else {
            panic!("expected exec_output");
        };
        assert_eq!(output.outcome, Some(ExecOutcome::Exited { code: 0 }));
        let stdout: Vec<u8> = output
            .chunks
            .into_iter()
            .filter(|chunk| chunk.stream == ExecStream::Stdout)
            .flat_map(|chunk| {
                base64::engine::general_purpose::STANDARD
                    .decode(&chunk.data_base64)
                    .unwrap()
            })
            .collect();
        assert_eq!(String::from_utf8_lossy(&stdout), "direct-immediate-523\n");
        command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecClose { exec_id: direct_id },
        )
        .await
        .unwrap();

        // 2) Enveloped wire ExecOpenJob: ExecStartNow + ExecRead arrive before offset-0 ExecWrite.
        let command = vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf '%s:%s' \"$SELECTED_523\" \"$CHARIOX_AGENT_WAKE_ID\"".into(),
        ];
        let Res::ExecOpened { exec_id: env_id } = command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecOpenJob {
                command: crate::jobs::wrap_command_for_wire(command.clone()),
                needs: JobNeeds {
                    memory_gib: Some(4096),
                    cpus: None,
                },
            },
        )
        .await
        .unwrap() else {
            panic!("expected exec_opened");
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let Res::ExecListed { execs } =
                    command_request(&router, DEFAULT_LOCAL_USER_ID, &room, Op::ExecList)
                        .await
                        .unwrap()
                else {
                    panic!("expected exec_listed");
                };
                if execs.iter().any(|exec| {
                    exec.exec_id == env_id
                        && matches!(exec.state, ExecState::Queued { .. })
                        && exec.command == command
                }) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("enveloped exec_open_job with 4096 GiB must queue with unwrapped display command");
        command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecStartNow {
                exec_id: env_id.clone(),
            },
        )
        .await
        .unwrap();
        let _ = command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecRead {
                exec_id: env_id.clone(),
                after_cursor: 0,
                wait_ms: 50,
            },
        )
        .await
        .unwrap();
        let envelope = serde_json::json!({
            "argv": command,
            "env": { "SELECTED_523": "wire-env" },
            "job_id": "job-523-wire"
        })
        .to_string()
            + "\n";
        let Res::ExecInput { next_offset } = command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecWrite {
                exec_id: env_id.clone(),
                offset: 0,
                data_base64: base64::engine::general_purpose::STANDARD.encode(envelope.as_bytes()),
            },
        )
        .await
        .expect("ExecStartNow and ExecRead must not close enveloped job stdin") else {
            panic!("expected exec_input");
        };
        command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecStdinClose {
                exec_id: env_id.clone(),
                offset: next_offset,
            },
        )
        .await
        .unwrap();
        let (stdout, outcome) = tokio::time::timeout(Duration::from_secs(5), async {
            let mut cursor = 0;
            let mut stdout = Vec::new();
            loop {
                let Res::ExecOutput { output } = command_request(
                    &router,
                    DEFAULT_LOCAL_USER_ID,
                    &room,
                    Op::ExecRead {
                        exec_id: env_id.clone(),
                        after_cursor: cursor,
                        wait_ms: 250,
                    },
                )
                .await
                .unwrap() else {
                    panic!("expected exec_output");
                };
                cursor = output.next_cursor;
                for chunk in output.chunks {
                    if chunk.stream == ExecStream::Stdout {
                        stdout.extend(
                            base64::engine::general_purpose::STANDARD
                                .decode(&chunk.data_base64)
                                .unwrap(),
                        );
                    }
                }
                if let Some(outcome) = output.outcome {
                    break (stdout, outcome);
                }
            }
        })
        .await
        .expect("enveloped exec_open_job must complete with envelope env");
        assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
        assert_eq!(String::from_utf8_lossy(&stdout), "wire-env:job-523-wire");
        command_request(
            &router,
            DEFAULT_LOCAL_USER_ID,
            &room,
            Op::ExecClose { exec_id: env_id },
        )
        .await
        .unwrap();
    });
}
