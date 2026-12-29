// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Real PTY launches and a throwaway kernel; no provider accounts or credentials.
use super::tests::{fixture_with_provider, popup, running, PASSKEY};
use super::*;
use crate::runtime::kernel_access::process::{inspect, ProcessIdentity};
use futures_util::{SinkExt, StreamExt};
use std::path::Path;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

struct ShellDrillShutdown(Option<tokio::sync::oneshot::Sender<()>>);
impl Drop for ShellDrillShutdown {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            let _ = stop.send(());
        }
    }
}

struct ShellDrillScratch(std::path::PathBuf);

impl ShellDrillScratch {
    fn new() -> Self {
        // macOS TMPDIR can make a normal test-worktree socket path exceed
        // sockaddr_un.sun_path. A canonical /tmp child stays short on both OSes.
        let root = std::fs::canonicalize("/tmp").unwrap().join(format!(
            "chariox-sudo-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ShellDrillScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn file(path: &Path) -> String {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(value) = std::fs::read_to_string(path) {
                if !value.is_empty() {
                    break value;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {}", path.display()))
}

fn root(f: &super::tests::Fixture) -> ProcessIdentity {
    f.state
        .owned
        .provider_process_tracking
        .read()
        .processes
        .values()
        .next()
        .unwrap()
        .identity
        .clone()
        .unwrap()
}

/// Launch may capture the PTY wrapper shell; a socket peer is inspected live,
/// once the wrapper has exec'd the provider program.
async fn exec_settled(launched: &ProcessIdentity) -> ProcessIdentity {
    let program = std::fs::canonicalize("/bin/bash").unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let current = inspect(launched.pid).unwrap().0;
            if Path::new(&current.executable) == program {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn sudo_shell_process_identity_rejects_pid_reuse_and_shared_provider() {
    let f = fixture_with_provider(Some("while :; do sleep 1; done"));
    let turn = running(&f);
    let launched = root(&f);
    let identity = exec_settled(&launched).await;
    assert_eq!(
        unsafe { libc::getsid(identity.pid as i32) },
        identity.pid as i32
    );
    assert_eq!(f.state.sudo_for_peer(&identity).unwrap(), turn);
    {
        let mut tracking = f.state.owned.provider_process_tracking.write();
        let launched = tracking
            .processes
            .values_mut()
            .next()
            .unwrap()
            .identity
            .as_mut()
            .unwrap();
        launched.executable = "launcher-before-exec".into();
        launched.version = launched.version.wrapping_add(1);
    }
    assert_eq!(f.state.sudo_for_peer(&identity).unwrap(), turn);
    let mut reused_peer = identity.clone();
    reused_peer.start += 1;
    assert!(f.state.sudo_for_peer(&reused_peer).is_err());
    {
        let mut tracking = f.state.owned.provider_process_tracking.write();
        tracking
            .processes
            .values_mut()
            .next()
            .unwrap()
            .identity
            .as_mut()
            .unwrap()
            .start += 1;
    }
    assert!(f.state.sudo_for_peer(&identity).is_err());
    {
        let mut tracking = f.state.owned.provider_process_tracking.write();
        let process = tracking.processes.values_mut().next().unwrap();
        process.identity = Some(identity.clone());
        process.owner_provider_run_ids.push("sibling-run".into());
    }
    assert!(f.state.sudo_for_peer(&identity).is_err());
}

#[tokio::test]
async fn sudo_shell_piped_claude_has_dedicated_session_and_tracked_identity() {
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
    };
    let f = fixture_with_provider(None);
    let launch = LaunchProviderRequest::new(
        &f.request.session_id,
        "claude",
        "claude",
        "default",
        "default",
    )
    .with_agent_id(f.request.target_agent_id.as_deref().unwrap());
    let mut run = RuntimeProviderRun::new(
        f.run.id(),
        &launch,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "claude:stream-json".into(),
            pty_target: None,
            pty_program: Some("/bin/sh".into()),
            pty_args: vec![
                "-c".into(),
                r#"while IFS= read -r line; do printf '%s\n' "$line"; done"#.into(),
            ],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    {
        let mut providers = f.state.owned.provider_store.write();
        providers.insert_run_for_test(run.clone());
        providers.initialize_runtime(&run).unwrap();
    }
    let identity = f
        .state
        .owned
        .provider_store
        .read()
        .launched_process_identities()
        .pop()
        .unwrap()
        .1;
    assert_eq!(
        unsafe { libc::getsid(identity.pid as i32) },
        identity.pid as i32
    );
    let turn = running(&f);
    assert_eq!(f.state.sudo_for_peer(&identity).unwrap(), turn);
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, &turn.agent_id)
        .unwrap();
    assert!(f.state.sudo_for_peer(&identity).is_err());
    // Fixture teardown owns the provider service and its piped child.
}

fn cleanup_pid(pid: u32) -> Option<i32> {
    i32::try_from(pid).ok().filter(|pid| *pid > 1)
}

#[test]
fn sudo_shell_cleanup_rejects_special_and_overflow_pids() {
    for pid in [0, 1, u32::MAX, i32::MAX as u32 + 1] {
        assert_eq!(cleanup_pid(pid), None, "unsafe signal target {pid}");
    }
    assert_eq!(cleanup_pid(2), Some(2));
}

struct SiblingCleanup(Vec<ProcessIdentity>);
impl SiblingCleanup {
    fn new(pids: Vec<u32>) -> Self {
        Self(
            pids.into_iter()
                .filter_map(|pid| inspect(pid).ok().map(|p| p.0))
                .collect(),
        )
    }
}
impl Drop for SiblingCleanup {
    fn drop(&mut self) {
        for identity in &self.0 {
            // No process groups or special PIDs; recheck birth identity before
            // signaling only the exact descendants this fixture started.
            if let Some(pid) = cleanup_pid(identity.pid).filter(|_| identity.alive()) {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }
}

#[tokio::test]
async fn sudo_shell_sibling_joining_process_group_has_no_authority() {
    let scratch = crate::test_support::TestWorktree::new("sudo-group");
    let script = scratch.path().join("siblings.py");
    std::fs::write(
        &script,
        r#"
import os, time, sys
root=sys.argv[1]
target=os.fork()
if target==0:
    os.setpgid(0,0)
    open(root+'/target','w').write(str(os.getpid()))
    while True: time.sleep(1)
while not os.path.exists(root+'/target'): time.sleep(.01)
sibling=os.fork()
if sibling==0:
    os.setpgid(0,target)
    open(root+'/sibling','w').write(str(os.getpid()))
    while True: time.sleep(1)
while True: time.sleep(1)
"#,
    )
    .unwrap();
    let f = fixture_with_provider(Some(&format!(
        "exec python3 '{}' '{}'",
        script.display(),
        scratch.path().display()
    )));
    running(&f);
    let target = file(&scratch.path().join("target"))
        .await
        .parse::<u32>()
        .unwrap();
    let sibling = file(&scratch.path().join("sibling"))
        .await
        .parse::<u32>()
        .unwrap();
    let _children = SiblingCleanup::new(vec![target, sibling]);
    assert_eq!(unsafe { libc::getpgid(target as i32) }, unsafe {
        libc::getpgid(sibling as i32)
    });
    let target_identity = inspect(target).unwrap().0;
    // Model the target's tracked boundary in a shared OS session, deliberately
    // weaker than today's setsid launch, to prove group membership is irrelevant.
    f.state
        .owned
        .provider_process_tracking
        .write()
        .processes
        .values_mut()
        .next()
        .unwrap()
        .identity = Some(target_identity.clone());
    assert!(f.state.sudo_for_peer(&target_identity).is_ok());
    assert!(f.state.sudo_for_peer(&inspect(sibling).unwrap().0).is_err());
}

#[test]
#[ignore = "shell CLI subprocess for the throwaway-kernel drill"]
fn sudo_shell_cli_child() {
    let Ok(root) = std::env::var("CHARIOX_SUDO_SHELL_PROBE_ROOT") else {
        return;
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = Path::new(&root);
            let (mut socket, _) = tokio_tungstenite::client_async(
                "ws://localhost/kernel",
                tokio::net::UnixStream::connect(root.join("kernel.sock"))
                    .await
                    .unwrap(),
            )
            .await
            .unwrap();
            socket
                .send(Message::Text(
                    std::fs::read_to_string(root.join("probe-frame.json"))
                        .unwrap_or_else(|_| {
                            serde_json::json!({"type":"request","request_id":"probe",
                            "command_id":"same-command-each-turn", "request":{"ListSessions":null}})
                            .to_string()
                        })
                        .into(),
                ))
                .await
                .unwrap();
            loop {
                match socket.next().await {
                    Some(Ok(Message::Text(text))) => {
                        let result: serde_json::Value = serde_json::from_str(&text).unwrap();
                        if result["request_id"] == "probe" {
                            std::fs::write(root.join("result"), text.as_bytes()).unwrap();
                            break;
                        }
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(error)) => panic!("probe socket error: {error}"),
                    None => panic!("probe socket closed before response"),
                }
            }
        });
}

/// Serves `f`'s kernel on `kernel.sock` in `root`, the socket its agents' shells reach, until
/// the returned shutdown is sent or dropped.
async fn serve_on_socket(
    f: &super::tests::Fixture,
    root: &Path,
) -> (
    ShellDrillShutdown,
    tokio::task::JoinHandle<Result<(), DaemonError>>,
) {
    let socket = root.join("kernel.sock");
    let mut config = f.state.owned.config_projection.snapshot();
    config.local_socket_path = socket.clone();
    config.runtime_mcp_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    f.state.owned.config_projection.update(config);
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(
        crate::runtime_transport::run_kernel_websocket_server_with_router_on_listener(
            Arc::new(f.router.clone()),
            std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
            async {
                let _ = stopped.await;
            },
        ),
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    (ShellDrillShutdown(Some(stop)), server)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sudo_shell_live_throwaway_kernel_cli_keeps_owner_authority_after_yield() {
    let scratch = ShellDrillScratch::new();
    let scratch_root = scratch.path();
    let executable = std::env::current_exe().unwrap();
    let cli = std::env::var("CHARIOX_SUDO_SHELL_CLI").ok();
    std::fs::write(scratch_root.join("command.chx"), "session list\n").unwrap();
    let cli_command = cli.as_ref().map(|cli| format!(
        "node '{cli}' run '{0}/command.chx' --kernel-url 'ws+unix://{0}/kernel.sock' > '{0}/cli-output' 2>&1; echo $? > '{0}/cli-status'", scratch_root.display()
    )).unwrap_or_default();
    let script = format!(
        r#"
while :; do
    if test -f '{0}/probe'; then
        rm '{0}/probe'
        CHARIOX_SUDO_SHELL_PROBE_ROOT='{0}' '{1}' sudo_shell_cli_child --ignored --nocapture
        {2}
    fi
    sleep .02
done
"#,
        scratch_root.display(),
        executable.display(),
        cli_command
    );
    let f = fixture_with_provider(Some(&script));
    let (mut shutdown, server) = serve_on_socket(&f, scratch_root).await;
    let state = f.state.clone();
    let request = f.request.clone();
    let entry = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
    });
    let prompt = popup(&f.state).await;
    f.state
        .answer_terminal_runtime_interaction(
            &prompt.session_id,
            &prompt.interaction_id,
            "approve",
            None,
            Some("local"),
            Some(&ApprovalPasskey::new(PASSKEY)),
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
    let response = entry.await.unwrap().unwrap();
    assert!(matches!(
        response,
        LocalDaemonResponse::PromptSubmitted { .. }
    ));
    // The OS birth fence deliberately rejects same-tick births. On a fast
    // builder the fixture can reach its probe within the admission tick.
    tokio::time::sleep(Duration::from_millis(30)).await;
    std::fs::write(scratch_root.join("probe"), "probe").unwrap();
    let allowed: serde_json::Value =
        serde_json::from_str(&file(&scratch_root.join("result")).await).unwrap();
    assert!(allowed["error"].is_null(), "{allowed}");
    assert!(!allowed["response"]["SessionsListed"]["sessions"]
        .as_array()
        .unwrap()
        .is_empty());
    if cli.is_some() {
        let status = file(&scratch_root.join("cli-status")).await;
        let output = file(&scratch_root.join("cli-output")).await;
        assert_eq!(status.trim(), "0", "{output}");
        println!(
            "chariox-shell sudo: {}",
            file(&scratch_root.join("cli-output")).await.trim()
        );
        std::fs::remove_file(scratch_root.join("cli-status")).unwrap();
    }
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    // Settle through the actual completion seam, rather than cancellation.
    f.state
        .owned
        .complete_local_prompt_without_advance(
            session.id(),
            f.request.target_agent_id.as_deref().unwrap(),
            Some(f.run.id()),
        )
        .unwrap()
        .expect("completed sudo prompt");
    std::fs::remove_file(scratch_root.join("result")).unwrap();
    std::fs::write(scratch_root.join("probe"), "probe").unwrap();
    // Row 405: the yield ends the window, not the owner's agent: its shell keeps the owner's
    // authority while its provider run is current.
    let after: serde_json::Value =
        serde_json::from_str(&file(&scratch_root.join("result")).await).unwrap();
    assert!(after["error"].is_null(), "{after}");
    if cli.is_some() {
        let status = file(&scratch_root.join("cli-status")).await;
        let output = file(&scratch_root.join("cli-output")).await;
        assert_eq!(status.trim(), "0", "{output}");
        println!("chariox-shell after yield: {}", output.trim());
    }
    println!(
        "live shell CLI: setsid root={}; ListSessions accepted during and after the window",
        root(&f).pid
    );
    let _ = shutdown.0.take().unwrap().send(());
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn sudo_shell_excludes_old_descendants_and_their_new_children() {
    let scratch = ShellDrillScratch::new();
    let script = scratch.path().join("birth-fence.py");
    std::fs::write(
        &script,
        r#"
import os, sys, time
root = sys.argv[1]
def wait(name):
    while not os.path.exists(root+'/'+name): time.sleep(.01)
def idle():
    while True: time.sleep(1)
old = os.fork()
if old == 0:
    open(root+'/old', 'w').write(str(os.getpid()))
    wait('go')
    grandchild = os.fork()
    if grandchild == 0:
        open(root+'/grandchild', 'w').write(str(os.getpid()))
        idle()
    idle()
wait('go')
new = os.fork()
if new == 0:
    open(root+'/new', 'w').write(str(os.getpid()))
    idle()
idle()
"#,
    )
    .unwrap();
    let f = fixture_with_provider(Some(&format!(
        "exec python3 '{}' '{}'",
        script.display(),
        scratch.path().display()
    )));
    let old = file(&scratch.path().join("old"))
        .await
        .parse::<u32>()
        .unwrap();
    // Make the old process unambiguously earlier than the admission tick.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let turn = running(&f);
    tokio::time::sleep(Duration::from_millis(30)).await;
    std::fs::write(scratch.path().join("go"), "go").unwrap();
    let new = file(&scratch.path().join("new"))
        .await
        .parse::<u32>()
        .unwrap();
    let grandchild = file(&scratch.path().join("grandchild"))
        .await
        .parse::<u32>()
        .unwrap();
    let _children = SiblingCleanup::new(vec![old, new, grandchild]);
    assert!(f.state.sudo_for_peer(&inspect(old).unwrap().0).is_err());
    assert!(f
        .state
        .sudo_for_peer(&inspect(grandchild).unwrap().0)
        .is_err());
    assert_eq!(
        f.state.sudo_for_peer(&inspect(new).unwrap().0).unwrap(),
        turn
    );
    assert_eq!(
        f.state
            .sudo_for_peer(&inspect(root(&f).pid).unwrap().0)
            .unwrap(),
        turn
    );
}

#[tokio::test]
async fn sudo_shell_interrupt_and_rotation_drop_process_authority() {
    for rotate in [false, true] {
        let f = fixture_with_provider(Some("while :; do sleep 1; done"));
        // The PTY launcher returns after starting its resource wrapper. Capture
        // the requester's Bash image after exec, before granting the turn.
        let launched = root(&f);
        let bash = std::fs::canonicalize("/bin/bash").unwrap();
        let identity = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok((current, _)) = inspect(launched.pid) {
                    assert_eq!(current.start, launched.start);
                    assert_eq!(current.uid, launched.uid);
                    if Path::new(&current.executable) == bash {
                        break current;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("fixture Bash should finish the launcher exec");
        let turn = running(&f);
        assert_eq!(f.state.sudo_for_peer(&identity).unwrap(), turn);
        if rotate {
            // The verifier uses the fixture's product-created encrypted Vault.
            let vault = f
                .state
                .owned
                .config_projection
                .snapshot()
                .user_config
                .credential_vault
                .path;
            f.state
                .change_vault_passphrase(
                    "local",
                    Path::new(&vault),
                    zeroize::Zeroizing::new(PASSKEY.into()),
                    zeroize::Zeroizing::new("rotated shell fixture".into()),
                )
                .await
                .unwrap();
        } else {
            let session = f
                .state
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            f.state
                .owned
                .prompt_state_owner
                .begin_cancelling_active_prompt(&session, &turn.agent_id)
                .unwrap();
        }
        assert!(
            identity.alive(),
            "test must leave the provider process alive"
        );
        assert!(f.state.sudo_for_peer(&identity).is_err());
        assert!(!f.state.sudo_peer_live(&turn.entry_id, &identity));
    }
}

// A host out of memory or descriptors cannot read /proc for a moment. That must not
// close an admitted sudo connection; only a confirmed exit or a lost turn does.
#[tokio::test]
async fn a_sudo_connection_survives_a_failure_to_read_its_peer() {
    use crate::runtime::kernel_access::process::fault;
    let f = fixture_with_provider(Some("while :; do sleep 1; done"));
    let turn = running(&f);
    let peer = exec_settled(&root(&f)).await;
    assert!(f.state.sudo_peer_live(&turn.entry_id, &peer));
    for errno in [libc::ENOMEM, libc::ENFILE, libc::EMFILE, libc::EIO] {
        let _fault = fault::inject(peer.pid, errno);
        assert!(
            f.state.sudo_peer_live(&turn.entry_id, &peer),
            "sudo connection closed by errno {errno}"
        );
        assert!(
            f.state.sudo_for_peer(&peer).is_err(),
            "a peer the host cannot read must not be admitted"
        );
    }
    assert!(f.state.sudo_peer_live(&turn.entry_id, &peer));
    assert!(!f.state.sudo_peer_live("sudo:another-turn", &peer));
    let reused = ProcessIdentity {
        start: peer.start + 1,
        ..peer.clone()
    };
    assert!(
        !f.state.sudo_peer_live(&turn.entry_id, &reused),
        "a pid that names another process is a confirmed exit"
    );
}

// An unreadable peer defers only the process check: the window and its bound turn are
// still judged on every call, so a window that ends under pressure stops delivery.
#[tokio::test]
async fn a_window_that_ends_while_its_peer_is_unreadable_closes_the_connection() {
    use crate::runtime::kernel_access::process::fault;
    type End = fn(&super::tests::Fixture, &KernelSudoTurn);
    let endings: [(&str, End); 3] = [
        ("expired", |f, turn| {
            let mut windows = f.state.owned.sudo_turns.lock().unwrap();
            windows.get_mut(&turn.entry_id).unwrap().deadline = Some(std::time::Instant::now());
        }),
        ("removed", |f, turn| {
            f.state
                .owned
                .sudo_turns
                .lock()
                .unwrap()
                .remove(&turn.entry_id);
        }),
        ("turn interrupted", |f, turn| {
            let session = f
                .state
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            f.state
                .owned
                .prompt_state_owner
                .begin_cancelling_active_prompt(&session, &turn.agent_id)
                .unwrap();
        }),
    ];
    for (name, end) in endings {
        let f = fixture_with_provider(Some("while :; do sleep 1; done"));
        let turn = running(&f);
        let peer = root(&f);
        let _fault = fault::inject(peer.pid, libc::ENOMEM);
        assert!(
            f.state.sudo_peer_live(&turn.entry_id, &peer),
            "{name}: live before"
        );
        end(&f, &turn);
        assert!(
            !f.state.sudo_peer_live(&turn.entry_id, &peer),
            "{name}: a window that ended must close the connection of an unreadable peer"
        );
    }
}

// MP-08/MP-10/MP-11 F1: Unix subscriptions share the window's owner/session fence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sudo_review_shell_subscriptions_are_owner_session_bound() {
    let scratch = ShellDrillScratch::new();
    let executable = std::env::current_exe().unwrap();
    let script = format!("while :; do if test -f '{0}/probe'; then rm '{0}/probe'; CHARIOX_SUDO_SHELL_PROBE_ROOT='{0}' '{1}' sudo_shell_cli_child --ignored; fi; sleep .02; done", scratch.path().display(), executable.display());
    let f = fixture_with_provider(Some(&script));
    let turn = running(&f);
    let other = crate::test_support::TestWorktree::new("sudo-other-session");
    let (other_session, guest, other_attachment) = {
        let mut app = f.app.lock().await;
        let mut sessions = crate::app::KernelSessionService::new(&mut app);
        let (session, _) = sessions.create_session(other.session_request()).unwrap();
        let attachment = sessions
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "other-owner",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let guest = sessions
            .attach(crate::attachment::AttachRequest::for_user(
                &turn.session_id,
                "guest",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                "guest",
            ))
            .unwrap();
        (session, guest, attachment)
    };
    let socket = scratch.path().join("kernel.sock");
    let mut config = f.state.owned.config_projection.snapshot();
    config.local_socket_path = socket.clone();
    config.runtime_mcp_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    f.state.owned.config_projection.update(config);
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let mut shutdown = ShellDrillShutdown(Some(stop));
    let server = tokio::spawn(
        crate::runtime_transport::run_kernel_websocket_server_with_router_on_listener(
            Arc::new(f.router.clone()),
            std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
            async {
                let _ = stopped.await;
            },
        ),
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut results = Vec::new();
    for (label, session, attachment, allowed) in [
        (
            "own",
            turn.session_id.as_str(),
            f.request.attachment_id.as_str(),
            true,
        ),
        // Row 405: any of the owner's sessions, through an attachment of the owner's own.
        (
            "other session",
            other_session.id(),
            other_attachment.id(),
            true,
        ),
        (
            "guest attachment",
            turn.session_id.as_str(),
            guest.id(),
            false,
        ),
    ] {
        let frame = serde_json::json!({"type":"subscribe","request_id":"probe","session_id":session,"attachment_id":attachment});
        std::fs::write(scratch.path().join("probe-frame.json"), frame.to_string()).unwrap();
        std::fs::write(scratch.path().join("probe"), "probe").unwrap();
        let result: serde_json::Value =
            serde_json::from_str(&file(&scratch.path().join("result")).await).unwrap();
        results.push((label, result["error"].is_null(), allowed));
        std::fs::remove_file(scratch.path().join("result")).unwrap();
    }
    let _ = shutdown.0.take().unwrap().send(());
    server.await.unwrap().unwrap();
    for (label, actual, expected) in results {
        assert_eq!(
            actual, expected,
            "{label}: subscription owner/session fence"
        );
    }
}

async fn wait_after_sudo_process_cutoff(f: &super::tests::Fixture, turn: &KernelSudoTurn) {
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let cutoff = f
        .state
        .owned
        .prompt_state_owner
        .sudo_bound_process_cutoff(
            &session,
            &turn.agent_id,
            &turn.entry_id,
            turn.prompt_id.as_deref().unwrap(),
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while crate::runtime::kernel_access::process::birth_cutoff().unwrap() <= cutoff {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("process birth clock should advance past the bound cutoff");
}

async fn wait_for_sleep_exec(pid: u32) -> ProcessIdentity {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok((identity, _)) = inspect(pid) {
                if Path::new(&identity.executable).file_name()
                    == Some(std::ffi::OsStr::new("sleep"))
                {
                    return identity;
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the forked shell child should exec sleep before its identity is captured")
}

// MP-08/MP-10/MP-11 F5: descendants belong to the bound turn that started them.
#[tokio::test]
async fn sudo_review_shell_cutoff_refreshes_for_each_bound_turn() {
    let scratch = ShellDrillScratch::new();
    let script = format!("while :; do for name in first next; do if test -f '{0}/start-'$name; then rm '{0}/start-'$name; sleep 300 & echo $! > '{0}/pid-'$name; fi; done; sleep .02; done", scratch.path().display());
    let f = fixture_with_provider(Some(&script));
    let mut turn = running(&f);
    wait_after_sudo_process_cutoff(&f, &turn).await;
    std::fs::write(scratch.path().join("start-first"), "start").unwrap();
    let first = file(&scratch.path().join("pid-first"))
        .await
        .trim()
        .parse::<u32>()
        .unwrap();
    // The parent publishes $! before its child execs. Capture the requested
    // executable, rather than a transient bash identity that exec invalidates.
    let mut children = SiblingCleanup::new(vec![first]);
    let first_identity = wait_for_sleep_exec(first).await;
    children.0 = vec![first_identity.clone()];
    assert!(f.state.sudo_for_peer(&first_identity).is_ok());
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let owner = &f.state.owned.prompt_state_owner;
    let mut projected = session.clone();
    owner.project_into_session(&mut projected);
    owner.restore_session_state(&projected);
    assert!(
        f.state.sudo_for_peer(&first_identity).is_ok(),
        "same prompt restoration preserves the cutoff"
    );
    owner.hold_sudo_work(&session, &turn.agent_id, &turn.entry_id, "sudo-exact-turn");
    owner
        .cancel_active_prompt_only(&session, &turn.agent_id)
        .unwrap();
    assert!(owner.admit_sudo_work_prompt(
        &session,
        &turn.agent_id,
        &turn.entry_id,
        "sudo-next-turn"
    ));
    let prompt = PromptQueueItem::new(
        "sudo-next-turn",
        &f.request.attachment_id,
        &turn.agent_id,
        "continue",
        PromptStatus::Queued,
    );
    owner
        .submit_prepared_prompt_with_queue_policy(&session, prompt, false, false)
        .unwrap();
    assert!(owner.bind_sudo_turn(&session, &turn.agent_id, "sudo-next-turn", &turn.entry_id));
    turn.prompt_id = Some("sudo-next-turn".into());
    f.state
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .insert(turn.entry_id.clone(), turn.clone());
    let retained_allowed = f.state.sudo_for_peer(&first_identity).is_ok();
    wait_after_sudo_process_cutoff(&f, &turn).await;
    std::fs::write(scratch.path().join("start-next"), "start").unwrap();
    let next = file(&scratch.path().join("pid-next"))
        .await
        .trim()
        .parse::<u32>()
        .unwrap();
    let next_identity = wait_for_sleep_exec(next).await;
    children.0.push(next_identity.clone());
    assert!(f.state.sudo_for_peer(&next_identity).is_ok());
    assert!(
        !retained_allowed,
        "prior turn descendant must lose shell authority"
    );
}

// MP-08/MP-10/MP-11: a spawn launcher is not the endpoint-serving provider.
#[tokio::test]
async fn sudo_shell_wrapper_native_endpoint_preserves_turn_fence() {
    for (mode, runtime_completion) in [("spawn", true), ("spawn", false), ("exec", true)] {
        let scratch = ShellDrillScratch::new();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let script = scratch.path().join("wrapper.py");
        std::fs::write(
            &script,
            r#"
import os, socket, sys, time
root, port, mode = sys.argv[1:]
def wait(name):
    while not os.path.exists(root+'/'+name): time.sleep(.01)
def idle():
    while True: time.sleep(1)
if mode == 'spawn':
    child = os.fork()
    if child == 0: os.execl(sys.executable, sys.executable, __file__, root, port, 'native')
    idle()
sock = socket.socket()
sock.bind(('127.0.0.1', int(port)))
sock.listen()
old = os.fork()
if old == 0:
    sock.close()
    open(root+'/old', 'w').write(str(os.getpid()))
    wait('old-go')
    if os.fork() == 0:
        open(root+'/old-grandchild', 'w').write(str(os.getpid()))
    idle()
open(root+'/native', 'w').write(str(os.getpid()))
for name in ['first', 'next']:
    wait('start-'+name)
    child = os.fork()
    if child == 0:
        sock.close()
        open(root+'/pid-'+name, 'w').write(str(os.getpid()))
        idle()
idle()
"#,
        )
        .unwrap();
        let f = super::tests::fixture_with_run_endpoint(
            Some(&format!(
                "exec python3 '{}' '{}' {port} {mode}",
                script.display(),
                scratch.path().display()
            )),
            false,
            "dev-stub",
            "dev-stub",
            Some(format!("http://127.0.0.1:{port}")),
        );
        let native = file(&scratch.path().join("native"))
            .await
            .parse::<u32>()
            .unwrap();
        let old = file(&scratch.path().join("old"))
            .await
            .parse::<u32>()
            .unwrap();
        let mut children = SiblingCleanup::new(vec![native, old]);
        let started = crate::app::StartedProviderLaunch {
            run: f.run.clone(),
            previous_active_run_id: None,
            older_launches: Vec::new(),
            focus_generation: f
                .state
                .owned
                .session_store
                .active_provider_run_and_focus_generation(f.run.session_id())
                .unwrap()
                .1,
            provider_credential_env: Default::default(),
        };
        if runtime_completion {
            f.state.finish_provider_launch(&started, None).await;
        } else {
            f.app
                .lock()
                .await
                .finish_provider_launch(&started, None)
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        let turn = running(&f);
        tokio::time::sleep(Duration::from_millis(30)).await;
        std::fs::write(scratch.path().join("start-first"), "start").unwrap();
        std::fs::write(scratch.path().join("old-go"), "start").unwrap();
        let first = file(&scratch.path().join("pid-first"))
            .await
            .parse::<u32>()
            .unwrap();
        let grandchild = file(&scratch.path().join("old-grandchild"))
            .await
            .parse::<u32>()
            .unwrap();
        children.0.push(inspect(first).unwrap().0);
        children.0.push(inspect(grandchild).unwrap().0);
        let first_identity = inspect(first).unwrap().0;
        assert_eq!(
            f.state
                .sudo_for_peer(&first_identity)
                .expect("wrapper native tool child must have current-turn authority"),
            turn
        );
        assert_eq!(
            f.state.sudo_for_peer(&inspect(native).unwrap().0).unwrap(),
            turn
        );
        assert!(f.state.sudo_for_peer(&inspect(old).unwrap().0).is_err());
        assert!(f
            .state
            .sudo_for_peer(&inspect(grandchild).unwrap().0)
            .is_err());
        let session = f
            .state
            .owned
            .session_store
            .get_session(&turn.session_id)
            .unwrap();
        let owner = &f.state.owned.prompt_state_owner;
        owner.hold_sudo_work(&session, &turn.agent_id, &turn.entry_id, "sudo-exact-turn");
        owner
            .cancel_active_prompt_only(&session, &turn.agent_id)
            .unwrap();
        assert!(owner.admit_sudo_work_prompt(
            &session,
            &turn.agent_id,
            &turn.entry_id,
            "wrapper-next-turn"
        ));
        let prompt = PromptQueueItem::new(
            "wrapper-next-turn",
            &f.request.attachment_id,
            &turn.agent_id,
            "continue",
            PromptStatus::Queued,
        );
        owner
            .submit_prepared_prompt_with_queue_policy(&session, prompt, false, false)
            .unwrap();
        assert!(owner.bind_sudo_turn(
            &session,
            &turn.agent_id,
            "wrapper-next-turn",
            &turn.entry_id
        ));
        let mut next_turn = turn;
        next_turn.prompt_id = Some("wrapper-next-turn".into());
        f.state
            .owned
            .sudo_turns
            .lock()
            .unwrap()
            .insert(next_turn.entry_id.clone(), next_turn.clone());
        assert!(
            f.state.sudo_for_peer(&first_identity).is_err(),
            "retained child must remain denied"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        std::fs::write(scratch.path().join("start-next"), "start").unwrap();
        let next = file(&scratch.path().join("pid-next"))
            .await
            .parse::<u32>()
            .unwrap();
        children.0.push(inspect(next).unwrap().0);
        assert_eq!(
            f.state.sudo_for_peer(&inspect(next).unwrap().0).unwrap(),
            next_turn
        );
    }
}

#[tokio::test]
async fn a_sub_agent_requests_one_owner_access_card_with_its_own_identity() {
    use crate::local::{KernelAccessHolderState, KernelAccessTerm, RequestKernelAccessRequest};
    for (choice, reply, term) in [
        ("approve", Some("5"), Some(KernelAccessTerm::Minutes(5))),
        (
            "approve",
            Some("until_exit"),
            Some(KernelAccessTerm::UntilHolderExits),
        ),
        ("refuse", None, None),
    ] {
        let f = fixture_with_provider(Some("while :; do sleep 1; done"));
        let identity = exec_settled(&root(&f)).await;
        let room_id = &f.request.session_id;
        let child_id = f.run.agent_instance_id().unwrap();
        let parent = {
            let mut app = f.app.lock().await;
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    crate::agent::CreateAgentRequest::new(room_id, "dev-stub").with_alias("parent"),
                )
                .unwrap()
        };
        f.state
            .set_agent_parent(
                "local",
                None,
                crate::local::SetAgentParentRequest {
                    session_id: room_id.clone(),
                    agent_id: child_id.to_owned(),
                    parent_agent_id: Some(parent.id().to_owned()),
                },
            )
            .await
            .unwrap();
        let room = f.state.owned.session_store.get_session(room_id).unwrap();
        let agent = f.state.owned.agent_store.get_agent(child_id).unwrap();
        assert!(agent.is_sub_agent());
        let request = RequestKernelAccessRequest {
            reason: Some("Check the test kernel".into()),
            holder_pid: None,
            no_wait: false,
            term: None,

            durable: false,
            reattach_only: false,
        };
        let request_access = f
            .state
            .request_kernel_access(identity.clone(), request.clone());
        let answer = async {
            let card = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let cards = f.state.passkey_prompts_for("local");
                    if let Some(card) = cards.first() {
                        assert_eq!(cards.len(), 1);
                        break card.clone();
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(card
                .message
                .contains(agent.alias().unwrap_or_else(|| agent.agent_ref())));
            assert!(card
                .message
                .contains(room.alias().unwrap_or_else(|| room.id())));
            assert!(card.message.contains("Check the test kernel"));
            let pending = f.state.kernel_access_status(&identity, None).unwrap();
            assert_eq!(pending.state, KernelAccessHolderState::Pending);
            assert!(pending
                .reason
                .unwrap()
                .message
                .contains("Waiting for the owner"));
            assert!(f.state.submit_kernel_access(&identity, &request).is_err());
            assert_eq!(f.state.passkey_prompts_for("local").len(), 1);
            f.state
                .answer_terminal_runtime_interaction(
                    &card.session_id,
                    &card.interaction_id,
                    choice,
                    reply,
                    Some("local"),
                    (choice == "approve")
                        .then(|| crate::local::ApprovalPasskey::new(PASSKEY))
                        .as_ref(),
                    None,
                    Some(crate::local::KernelConnectionClass::Terminal),
                )
                .await
                .unwrap();
        };
        let (grant, ()) = tokio::join!(request_access, answer);
        if let Some(term) = term {
            let grant = grant.unwrap();
            assert_eq!(grant.holder_pid, identity.pid);
            assert_eq!(grant.term, term);
            let grants = f.state.access_grants_for(&identity).unwrap();
            assert_eq!(grants.len(), 1);
            assert_eq!(grants[0].summary.grant_id, grant.grant_id);
        } else {
            assert!(grant
                .unwrap_err()
                .to_string()
                .contains("The owner denied kernel access"));
            let status = f.state.kernel_access_status(&identity, None).unwrap();
            assert_eq!(status.state, KernelAccessHolderState::Ended);
            assert_eq!(status.reason.unwrap().code, "kernel_access_request_denied");
        }
        assert!(f.state.passkey_prompts_for("local").is_empty());
    }
}

/// Row 776: the owner's agent starts a background command from a shell call that then exits.
/// Covered while it was in the agent's tree, the command keeps the agent's access after the
/// shell is gone; an uncovered sibling does not, and nothing outside the tree can be covered.
#[tokio::test]
async fn an_owners_agent_covers_its_background_process_past_the_shell_that_started_it() {
    let scratch = ShellDrillScratch::new();
    let dir = scratch.path().display().to_string();
    let script = format!(
        "(sleep 120 & echo $! > {dir}/covered; sleep 120 & echo $! > {dir}/uncovered; \
         while [ ! -e {dir}/release ]; do sleep 0.05; done) & while :; do sleep 1; done"
    );
    let f = fixture_with_provider(Some(&script));
    let _turn = running(&f);
    let covered: u32 = file(&scratch.path().join("covered"))
        .await
        .trim()
        .parse()
        .unwrap();
    let uncovered: u32 = file(&scratch.path().join("uncovered"))
        .await
        .trim()
        .parse()
        .unwrap();
    // The shell publishes $! before its child execs: read identities only once both run `sleep`.
    wait_for_sleep_exec(covered).await;
    wait_for_sleep_exec(uncovered).await;
    let identity = |pid: u32| inspect(pid).unwrap().0;
    let reach = f
        .state
        .reach_for_peer(&identity(covered))
        .expect("the command is in the agent's tree while its shell runs");
    assert!(f.state.reach_for_peer(&identity(uncovered)).is_ok());
    let process = f
        .state
        .cover_agent_process(
            &reach.run_id,
            &crate::local::CoverKernelAccessProcessRequest {
                pid: covered,
                start: Some(identity(covered).start),
            },
        )
        .expect("the owner's agent covers its own background command");
    assert_eq!(process.pid, covered);
    // The kernel's own process is outside any agent's tree.
    assert!(f
        .state
        .cover_agent_process(
            &reach.run_id,
            &crate::local::CoverKernelAccessProcessRequest {
                pid: std::process::id(),
                start: None,
            },
        )
        .is_err());

    std::fs::write(scratch.path().join("release"), b"1").unwrap();
    let shell_gone =
        |pid: u32| f.state.reach_for_peer(&identity(pid)).is_err() || parent_of(pid) == Some(1);
    tokio::time::timeout(Duration::from_secs(15), async {
        while !shell_gone(uncovered) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the shell that linked the commands to the agent exits");
    assert!(
        f.state.reach_for_peer(&identity(uncovered)).is_err(),
        "an uncovered command loses the agent's access with its shell"
    );
    let kept = f
        .state
        .reach_for_peer(&identity(covered))
        .expect("the covered command keeps the agent's access after its shell exits");
    assert_eq!(kept.id, reach.id);
    for pid in [covered, uncovered] {
        // SAFETY: one signal to exactly the pids this test started.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }
}

/// The pid of `pid`'s parent now, from the OS, as the kernel reads it on every platform.
fn parent_of(pid: u32) -> Option<u32> {
    inspect(pid).ok().map(|(_, parent)| parent)
}

/// Row 776: a command covered while it was still its launcher keeps the agent's access after
/// it execs in the same process and after the shell that linked it to the agent exits.
#[tokio::test]
async fn an_owners_agent_cover_survives_the_exec_of_the_covered_launcher() {
    let scratch = ShellDrillScratch::new();
    let dir = scratch.path().display().to_string();
    let script = format!(
        "(sh -c 'echo 1 > {dir}/running; while [ ! -e {dir}/exec ]; do sleep 0.05; done; exec sleep 120' & \
         echo $! > {dir}/launcher; sleep 120 & echo $! > {dir}/sibling; \
         while [ ! -e {dir}/release ]; do sleep 0.05; done) & while :; do sleep 1; done"
    );
    let f = fixture_with_provider(Some(&script));
    let _turn = running(&f);
    let pid = |name: &str| {
        let path = scratch.path().join(name);
        async move { file(&path).await.trim().parse::<u32>().unwrap() }
    };
    let (launcher, sibling) = (pid("launcher").await, pid("sibling").await);
    // The shell publishes $! before its child execs: wait until the launcher itself runs.
    file(&scratch.path().join("running")).await;
    let identity = |pid: u32| inspect(pid).unwrap().0;
    let cover = |pid: u32| {
        let run_id = f.state.reach_for_peer(&identity(pid)).unwrap().run_id;
        f.state.cover_agent_process(
            &run_id,
            &crate::local::CoverKernelAccessProcessRequest { pid, start: None },
        )
    };
    let reach = f.state.reach_for_peer(&identity(launcher)).unwrap();
    cover(launcher).expect("the agent covers its launcher before it execs");
    let shell = parent_of(launcher).unwrap();

    std::fs::write(scratch.path().join("exec"), b"1").unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !identity(launcher).executable.ends_with("/sleep") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the launcher execs its command in the same process");
    let _cleanup = SiblingCleanup::new(vec![launcher, sibling]);
    // A later cover by the agent keeps the earlier one, which now runs another program.
    cover(sibling).expect("the agent covers a second command");

    std::fs::write(scratch.path().join("release"), b"1").unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while parent_of(launcher) == Some(shell) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the shell that linked the command to the agent exits");
    let kept = f
        .state
        .reach_for_peer(&identity(launcher))
        .expect("the exec'd command keeps the agent's access after its shell exits");
    assert_eq!(kept.id, reach.id);
    assert!(f.state.reach_for_peer(&identity(sibling)).is_ok());
}

/// Row 776: an agent's covers end with its run, on either teardown of the run, so the covers
/// of ended runs do not pile up for every later access lookup to carry.
#[tokio::test]
async fn an_owners_agent_covers_end_with_its_run() {
    let scratch = ShellDrillScratch::new();
    let dir = scratch.path().display().to_string();
    let script = format!(
        "(sleep 120 & echo $! > {dir}/covered; \
         while [ ! -e {dir}/release ]; do sleep 0.05; done) & while :; do sleep 1; done"
    );
    let f = fixture_with_provider(Some(&script));
    let _turn = running(&f);
    let covered: u32 = file(&scratch.path().join("covered"))
        .await
        .trim()
        .parse()
        .unwrap();
    // The shell publishes $! before its child execs: capture the `sleep`, not the shell.
    let identity = wait_for_sleep_exec(covered).await;
    let _cleanup = SiblingCleanup::new(vec![covered]);
    let run_id = f.state.reach_for_peer(&identity).unwrap().run_id;
    f.state
        .cover_agent_process(
            &run_id,
            &crate::local::CoverKernelAccessProcessRequest {
                pid: covered,
                start: None,
            },
        )
        .unwrap();
    let covers = || {
        f.state
            .owned
            .provider_process_tracking
            .snapshot()
            .agent_covered
    };
    assert!(covers().contains_key(&run_id));

    // Removal makes one attempt and keeps a provider tree that has not stopped yet for a retry.
    crate::test_support::retry_while_retiring(&mut *f.app.lock().await, |app| {
        crate::app::ProviderProcessTracker::new(app).remove_run(&run_id)
    })
    .unwrap();
    assert!(
        !covers().contains_key(&run_id),
        "the ended run's covers stay behind"
    );
    assert!(f.state.reach_for_peer(&identity).is_err());

    // The runtime's teardown of a run takes them as well.
    f.state
        .owned
        .provider_process_tracking
        .write()
        .agent_covered
        .insert(run_id.clone(), vec![identity]);
    f.state
        .owned
        .remove_provider_process_tracking_for_run(&run_id, None);
    assert!(
        !covers().contains_key(&run_id),
        "the ended run's covers stay behind"
    );
}

/// Row 776: a cover verified while its run was live and stored after the run's teardown dropped
/// the run's covers does not bring them back: the ended run's entry stays gone.
#[tokio::test]
async fn a_cover_stored_after_its_runs_teardown_leaves_no_entry() {
    let scratch = ShellDrillScratch::new();
    let dir = scratch.path().display().to_string();
    let script = format!(
        "(sleep 120 & echo $! > {dir}/covered; \
         while [ ! -e {dir}/release ]; do sleep 0.05; done) & while :; do sleep 1; done"
    );
    let f = fixture_with_provider(Some(&script));
    let _turn = running(&f);
    let covered: u32 = file(&scratch.path().join("covered"))
        .await
        .trim()
        .parse()
        .unwrap();
    let _cleanup = SiblingCleanup::new(vec![covered]);
    let run_id = f
        .state
        .reach_for_peer(&wait_for_sleep_exec(covered).await)
        .unwrap()
        .run_id;
    // The teardown has ended the run and dropped its covers; its process tree is still tracked,
    // as it is until the same teardown removes it.
    let mut ended = f.state.owned.provider_store.get_run(&run_id).unwrap();
    ended.mark_ended();
    f.state
        .owned
        .provider_store
        .write()
        .insert_run_for_test(ended);
    f.state
        .owned
        .provider_process_tracking
        .write()
        .agent_covered
        .remove(&run_id);

    let refused = f.state.cover_agent_process(
        &run_id,
        &crate::local::CoverKernelAccessProcessRequest {
            pid: covered,
            start: None,
        },
    );
    assert!(
        !f.state
            .owned
            .provider_process_tracking
            .snapshot()
            .agent_covered
            .contains_key(&run_id),
        "the ended run's covers came back"
    );
    assert_eq!(
        crate::runtime::kernel_access::Refusal::exact(&refused.unwrap_err()),
        Some(crate::runtime::kernel_access::Refusal::Ended)
    );
}

/// Row 776: restart recovery ends the handed-over runs no recovered prompt claimed, and with them
/// the covers the hot reload carried for them; a claimed, running run keeps its covers.
#[tokio::test]
async fn restart_recovery_ends_the_covers_of_unclaimed_handed_over_runs() {
    let f = fixture_with_provider(None);
    let cover = inspect(std::process::id()).unwrap().0;
    let unclaimed = "a-handed-over-run-no-prompt-claimed".to_string();
    let covers = BTreeMap::from([
        (f.run.id().to_string(), vec![cover.clone()]),
        (unclaimed.clone(), vec![cover.clone()]),
    ]);
    f.state
        .owned
        .provider_process_tracking
        .write()
        .agent_covered = covers;

    f.state.end_agent_covers_left_by_restart();

    assert_eq!(
        f.state
            .owned
            .provider_process_tracking
            .snapshot()
            .agent_covered,
        BTreeMap::from([(f.run.id().to_string(), vec![cover])]),
        "the unclaimed run's covers stay behind"
    );
}

/// Row 776: a stopping kernel has copied, or is about to copy, the covers it hands to the next
/// program, so it refuses a later cover for a retry there instead of acknowledging one it drops.
#[tokio::test]
async fn a_stopping_kernel_refuses_an_owners_agent_cover_for_a_retry() {
    let scratch = ShellDrillScratch::new();
    let dir = scratch.path().display().to_string();
    let script = format!(
        "(sleep 120 & echo $! > {dir}/covered; \
         while [ ! -e {dir}/release ]; do sleep 0.05; done) & while :; do sleep 1; done"
    );
    let f = fixture_with_provider(Some(&script));
    let _turn = running(&f);
    let covered: u32 = file(&scratch.path().join("covered"))
        .await
        .trim()
        .parse()
        .unwrap();
    let _cleanup = SiblingCleanup::new(vec![covered]);
    let run_id = f
        .state
        .reach_for_peer(&wait_for_sleep_exec(covered).await)
        .unwrap()
        .run_id;
    let stopping = |value: bool| {
        f.state
            .owned
            .kernel_stopping
            .store(value, std::sync::atomic::Ordering::SeqCst)
    };
    stopping(true);
    let refused = f.state.cover_agent_process(
        &run_id,
        &crate::local::CoverKernelAccessProcessRequest {
            pid: covered,
            start: None,
        },
    );
    stopping(false);
    let refusal = crate::runtime::kernel_access::Refusal::exact(&refused.unwrap_err());
    assert_eq!(
        refusal,
        Some(crate::runtime::kernel_access::Refusal::Unconfirmed)
    );
    assert!(refusal.unwrap().transport_error().retryable);
    assert!(!f
        .state
        .owned
        .provider_process_tracking
        .snapshot()
        .agent_covered
        .contains_key(&run_id));
}

#[test]
#[ignore = "background command of the owner's agent for the cover drill"]
fn agent_cover_background_child() {
    let (Ok(root), Ok(label)) = (
        std::env::var("CHARIOX_AGENT_COVER_ROOT"),
        std::env::var("CHARIOX_AGENT_COVER_LABEL"),
    ) else {
        return;
    };
    // Its own session, as a detached command's: the end of the agent's terminal leaves it running.
    unsafe { libc::setsid() };
    let root = Path::new(&root);
    let go = root.join(format!("{label}-go"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            loop {
                let Ok(frame) = std::fs::read_to_string(&go) else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                std::fs::remove_file(&go).unwrap();
                let (mut socket, _) = tokio_tungstenite::client_async(
                    "ws://localhost/kernel",
                    tokio::net::UnixStream::connect(root.join("kernel.sock"))
                        .await
                        .unwrap(),
                )
                .await
                .unwrap();
                socket.send(Message::Text(frame.into())).await.unwrap();
                let text = loop {
                    match socket.next().await {
                        Some(Ok(Message::Text(text))) => {
                            let result: serde_json::Value = serde_json::from_str(&text).unwrap();
                            if result["request_id"] == "probe" {
                                break text;
                            }
                        }
                        Some(Ok(_)) => continue,
                        Some(Err(error)) => panic!("background probe socket error: {error}"),
                        None => panic!("background probe socket closed before response"),
                    }
                };
                let partial = root.join(format!("{label}-result.partial"));
                std::fs::write(&partial, text.as_bytes()).unwrap();
                std::fs::rename(&partial, root.join(format!("{label}-result"))).unwrap();
            }
        });
}

/// What the background command `label` got back for `request` through the kernel's socket.
async fn from_background(
    root: &Path,
    label: &str,
    request: serde_json::Value,
) -> serde_json::Value {
    let result = root.join(format!("{label}-result"));
    let _ = std::fs::remove_file(&result);
    let frame = serde_json::json!({"type": "request", "request_id": "probe",
        "command_id": format!("{label}-{}", rand::random::<u64>()), "request": request});
    // Renamed into place, so the command never reads a half-written request.
    let partial = root.join(format!("{label}-go.partial"));
    std::fs::write(&partial, frame.to_string()).unwrap();
    std::fs::rename(&partial, root.join(format!("{label}-go"))).unwrap();
    let response = serde_json::from_str(&file(&result).await).unwrap();
    std::fs::remove_file(&result).unwrap();
    response
}

/// Row 776 through the real socket: the owner's agent covers a background command from its shell;
/// once the shell exits, the command still has the agent's access and a sibling it did not cover
/// has none; the cover ends with the agent's run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_owners_agent_covers_its_background_command_through_the_kernel_socket() {
    // Sibling tests in the shared binary call `shutdown_cleanup()`, which records a process-wide
    // `process_resources::end_owner(None, None)`. That makes `hand_jobs_to_agent()` see its owner
    // as ended during `remove_run()` and tear down the detached `covered` child before the final
    // probes run (row 2189). Isolate this test in its own process.
    crate::test_support::isolated_env_test!();
    let scratch = ShellDrillScratch::new();
    let root = scratch.path();
    let executable = std::env::current_exe().unwrap();
    let background = |label: &str| {
        format!(
            "CHARIOX_AGENT_COVER_ROOT='{0}' CHARIOX_AGENT_COVER_LABEL={label} '{1}' \
             agent_cover_background_child --ignored > /dev/null 2>&1 & echo $! > '{0}/{label}'",
            root.display(),
            executable.display()
        )
    };
    let script = format!(
        r#"
(
    {2}
    {3}
    while [ ! -e '{0}/release' ]; do
        if test -f '{0}/probe'; then
            rm '{0}/probe'
            CHARIOX_SUDO_SHELL_PROBE_ROOT='{0}' '{1}' sudo_shell_cli_child --ignored > /dev/null 2>&1
        fi
        sleep .02
    done
) &
while :; do sleep 1; done
"#,
        root.display(),
        executable.display(),
        background("covered"),
        background("sibling"),
    );
    let f = fixture_with_provider(Some(&script));
    let (mut shutdown, server) = serve_on_socket(&f, root).await;
    let _turn = running(&f);
    let pid = |label: &str| {
        let path = root.join(label);
        async move { file(&path).await.trim().parse::<u32>().unwrap() }
    };
    let (covered, sibling) = (pid("covered").await, pid("sibling").await);
    let settled = |pid: u32| {
        let executable = std::fs::canonicalize(&executable).unwrap();
        async move {
            tokio::time::timeout(Duration::from_secs(15), async {
                while Path::new(&inspect(pid).unwrap().0.executable) != executable {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    settled(covered).await;
    settled(sibling).await;
    let _cleanup = SiblingCleanup::new(vec![covered, sibling]);
    let shell = parent_of(covered).unwrap();

    // The shell names the command it started, as `chariox access cover --pid $!` does.
    std::fs::write(
        root.join("probe-frame.json"),
        serde_json::json!({"type": "request", "request_id": "probe", "command_id": "cover",
            "request": {"CoverKernelAccessProcess": {"pid": covered}}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(root.join("probe"), "probe").unwrap();
    let cover: serde_json::Value = serde_json::from_str(&file(&root.join("result")).await).unwrap();
    assert!(cover["error"].is_null(), "{cover}");
    assert_eq!(
        cover["response"]["KernelAccessCovered"]["process"]["pid"],
        covered
    );

    std::fs::write(root.join("release"), b"1").unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while parent_of(covered) == Some(shell) || parent_of(sibling) == Some(shell) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the shell that linked the commands to the agent exits");
    let status = serde_json::json!({"GetKernelAccessStatus": {}});
    let list = serde_json::json!({"ListSessions": null});
    let state = |response: &serde_json::Value| {
        response["response"]["KernelAccessStatus"]["status"]["state"].clone()
    };
    let kept = from_background(root, "covered", status.clone()).await;
    assert_eq!(state(&kept), "granted", "{kept}");
    let listed = from_background(root, "covered", list.clone()).await;
    assert!(listed["error"].is_null(), "{listed}");
    let refused = from_background(root, "sibling", list.clone()).await;
    assert!(!refused["error"].is_null(), "{refused}");
    assert_ne!(
        state(&from_background(root, "sibling", status.clone()).await),
        "granted"
    );

    // Removal makes one attempt and keeps a provider tree that has not stopped yet for a retry.
    crate::test_support::retry_while_retiring(&mut *f.app.lock().await, |app| {
        crate::app::ProviderProcessTracker::new(app).remove_run(f.run.id())
    })
    .unwrap();
    let ended = from_background(root, "covered", status).await;
    assert_ne!(state(&ended), "granted", "{ended}");
    let refused = from_background(root, "covered", list).await;
    assert!(!refused["error"].is_null(), "{refused}");

    let _ = shutdown.0.take().unwrap().send(());
    server.await.unwrap().unwrap();
}
