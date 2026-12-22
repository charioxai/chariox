//! Real separate processes on the real Unix and TCP listeners. The holder and
//! kernel are siblings, just as an external agent and a laptop kernel are.
use super::*;
use std::io::BufRead;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::process::{Child, Command, Stdio};
use tokio_tungstenite::{client_async, MaybeTlsStream, WebSocketStream};

const PASSKEY: &str = "Access TEST Passkey";
const AUTH: &str = "test-terminal";
const SESSION: &str = "access-session";
const PROJECT_TEST_MODEL: &str = "claude-sonnet-5-5";

fn kernel_access_socket(root: &Path) -> PathBuf {
    // Isolated tests nest TMPDIR, so it cannot also be the sockaddr_un prefix.
    PathBuf::from(format!("/tmp/chariox-{}", unsafe { libc::geteuid() })).join(format!(
        "access-{}.sock",
        root.file_name().unwrap().to_string_lossy()
    ))
}

mod cover;
mod covered_kernels;
mod credential_authority;
mod job_cover;
mod outbound_credentials;
mod owner_cards;
mod standing;
mod vault_secret;
mod waiter;

#[test]
#[ignore = "subprocess entry point"]
fn kernel_access_child_server() {
    let Ok(root) = std::env::var("CHARIOX_ACCESS_TEST_ROOT") else {
        return;
    };
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .unwrap()
        .block_on(async {
            let root = PathBuf::from(root);
            std::fs::write(root.join("started"), "").unwrap();
            let worktree = root.join("worktree");
            std::fs::create_dir(&worktree).unwrap();
            let tcp = StdTcpListener::bind("127.0.0.1:0").unwrap();
            let addr = tcp.local_addr().unwrap();
            let mcp = StdTcpListener::bind("127.0.0.1:0").unwrap();
            let mut config = daemon_config_for_runtime_mcp_listener(&mcp);
            config.local_socket_path = kernel_access_socket(&root);
            // Sudo exercises an ordinary home kernel. A retained publication
            // kernel has a separate preparation barrier before prompt admission.
            config.publication_control_state_root =
                (std::env::var("CHARIOX_ACCESS_TEST_SUDO").as_deref() != Ok("1"))
                    .then(|| root.join("control"));
            config.user_config_path = root.join("private/config.toml");
            config.user_config.credential_vault.backend =
                crate::config::CredentialVaultBackend::CharioxEncrypted;
            let vault = root.join("vault").join("vault.json");
            config.user_config.credential_vault.path = vault.to_string_lossy().into_owned();
            config.user_config.credential_vault.unlock_policy =
                crate::config::CredentialVaultUnlockPolicy::KernelInit;
            crate::secret::create_chariox_encrypted_vault_for_test(&vault, PASSKEY).unwrap();
            let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
            crate::test_support::seed_default_account_models(&app, "claude", &[PROJECT_TEST_MODEL]);
            let credential_session =
                std::env::var("CHARIOX_ACCESS_TEST_CREDENTIAL_SESSION").as_deref() == Ok("1");
            for id in [SESSION, "other-session"]
                .into_iter()
                .chain(credential_session.then_some("credential-session"))
            {
                let mut session = crate::session::RuntimeSession::new(
                    id,
                    crate::session::ProjectId::test(),
                    // A valid alias can collide with another session's ID.
                    // Scoping must use the same ID-first resolver as dispatch.
                    Some(
                        if id == SESSION {
                            "other-session"
                        } else if id == "other-session" {
                            "other-alias"
                        } else {
                            "credential-alias"
                        }
                        .into(),
                    ),
                    "workspace",
                    worktree.to_str().unwrap(),
                    "machine",
                    "kernel",
                );
                session.add_member(
                    "guest",
                    Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                    crate::session::CollaborationLevel::Full,
                );
                app.sessions_mut().restore_session(session);
            }
            for id in ["access-vault-agent", "access-second-agent"] {
                app.agents_mut()
                    .restore_agent(crate::agent::AgentInstance::new(
                        id,
                        id,
                        SESSION,
                        None,
                        "claude",
                        None,
                        None,
                        None,
                        crate::agent::GridPosition::new(0, 0, 1, 1),
                    ));
            }
            // Sub-agents two levels down, whose cards are the owner's too.
            for (id, parent) in [
                ("access-sub-agent", "access-vault-agent"),
                ("access-sub-sub-agent", "access-sub-agent"),
            ] {
                let mut agent = crate::agent::AgentInstance::new(
                    id,
                    id,
                    SESSION,
                    None,
                    "claude",
                    None,
                    None,
                    None,
                    crate::agent::GridPosition::new(0, 0, 1, 1),
                );
                agent.set_parent_agent(Some(crate::agent::AgentRef::local(parent)));
                app.agents_mut().restore_agent(agent);
            }
            // MP-11: a different owner session holds a worker admission credential.
            if credential_session {
                let mut remote = crate::agent::AgentInstance::new(
                    "remote-canary",
                    "remote-canary",
                    "credential-session",
                    None,
                    "codex",
                    None,
                    None,
                    None,
                    crate::agent::GridPosition::new(0, 0, 1, 1),
                );
                remote.set_remote_execution(Some(crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker".into(),
                    worker_machine_id: "worker-machine".into(),
                    execution_lease_id: "lease".into(),
                    leased_agent_id: "leased".into(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: Some(outbound_credentials::CANARY.into()),
                    relay_peer_protocol_version: None,
                    worker_worktree_id: None,
                }));
                app.agents_mut().restore_agent(remote);
            }
            let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
                Arc::new(Mutex::new(app)),
                32,
            ));
            let runtime = router.runtime_state();
            let _critical = runtime
                .raise_critical_approval_for_test(SESSION, "critical-test")
                .await;
            let (stop, stopped) = oneshot::channel();
            let control_root = root.clone();
            tokio::spawn(async move {
                loop {
                    sleep(Duration::from_millis(20)).await;
                    if let Ok(action) = std::fs::read_to_string(control_root.join("command")) {
                        std::fs::remove_file(control_root.join("command")).unwrap();
                        if action == "stop" {
                            let _ = stop.send(());
                            break;
                        }
                        if action == "credential-check" {
                            let state = runtime
                                .session_state_response(crate::local::GetSessionStateRequest {
                                    session_id: "credential-session".into(),
                                })
                                .unwrap();
                            let populated = serde_json::to_string(&state)
                                .unwrap()
                                .contains(outbound_credentials::CANARY);
                            std::fs::write(
                                control_root.join("credential-present"),
                                populated.to_string(),
                            )
                            .unwrap();
                        } else if action == "noinherit" || action == "kernelchild" {
                            let previous = (action == "noinherit")
                                .then(|| runtime.use_kernel_ancestor_holder_for_test());
                            let root = control_root.clone();
                            let status = tokio::task::spawn_blocking(move || {
                                Command::new(std::env::current_exe().unwrap())
                                    .args([
                                        "kernel_access_descendant_child",
                                        "--ignored",
                                        "--nocapture",
                                    ])
                                    .env("CHARIOX_ACCESS_TEST_CLIENT", root)
                                    .env("CHARIOX_ACCESS_TEST_KERNEL_CHILD", "1")
                                    .stdout(Stdio::null())
                                    .status()
                                    .unwrap()
                            })
                            .await
                            .unwrap();
                            if let Some(previous) = previous {
                                runtime.restore_access_holder_for_test(previous);
                            }
                            assert!(status.success());
                        } else {
                            runtime.control_access_for_test(&action, &vault).await;
                        }
                        std::fs::write(control_root.join("ack"), &action).unwrap();
                    }
                }
            });
            // Renamed into place: a client reading a half-written address got an empty URI.
            std::fs::write(root.join("ready.tmp"), addr.to_string()).unwrap();
            std::fs::rename(root.join("ready.tmp"), root.join("ready")).unwrap();
            run_kernel_websocket_server_with_bound_listeners(
                router,
                adopt_std_listener(tcp, "tcp").unwrap(),
                adopt_std_listener(mcp, "mcp").unwrap(),
                KernelLocalAuth::LocalToken(Arc::new(local_auth::LocalTokenAuth::new(AUTH.into()))),
                async {
                    let _ = stopped.await;
                },
            )
            .await
            .unwrap();
        });
}

#[test]
#[ignore = "subprocess entry point"]
fn kernel_access_client_child() {
    let Ok(root) = std::env::var("CHARIOX_ACCESS_TEST_CLIENT") else {
        return;
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (mut socket, _) = client_async(
                "ws://localhost/kernel",
                tokio::net::UnixStream::connect(kernel_access_socket(Path::new(&root)))
                    .await
                    .unwrap(),
            )
            .await
            .unwrap();
            println!("ACCESS_READY");
            std::io::stdout().flush().unwrap();
            let mut descendants = Vec::new();
            let mut shells = std::collections::BTreeMap::new();
            for line in std::io::stdin().lock().lines() {
                let line = line.unwrap();
                if line == "exit" {
                    break;
                }
                if let Some(payload) = line.strip_prefix("write-only ") {
                    socket.send(Message::Text(payload.to_owned().into())).await.unwrap();
                    println!("ACCESS {{\"written\":true}}");
                } else if line == "reconnect" {
                    // The parent observes the committed effect over TCP before
                    // dropping this socket without reading its response.
                    let (fresh, _) = client_async("ws://localhost/kernel",
                        tokio::net::UnixStream::connect(kernel_access_socket(Path::new(&root))).await.unwrap()).await.unwrap();
                    socket = fresh;
                    println!("ACCESS {{\"reconnected\":true}}");
                } else if line == "subscriber" {
                    let child = Command::new(std::env::current_exe().unwrap())
                        .args(["kernel_access_idle_descendant", "--ignored", "--nocapture"])
                        .env("CHARIOX_ACCESS_TEST_CLIENT", &root)
                        .stdout(Stdio::null())
                        .stderr(Stdio::inherit())
                        .spawn()
                        .unwrap();
                    let identity = crate::runtime::kernel_access::process::inspect(child.id())
                        .unwrap()
                        .0;
                    std::fs::write(
                        Path::new(&root).join("descendant-pid"),
                        format!("{} {}", identity.pid, identity.start),
                    )
                    .unwrap();
                    timeout(Duration::from_secs(5), async {
                        while !Path::new(&root).join("descendant-ready").exists() {
                            sleep(Duration::from_millis(20)).await;
                        }
                    })
                    .await
                    .unwrap();
                    descendants.push(child);
                    println!("ACCESS {{\"subscriber\":true}}");
                } else if let Some(label) = line.strip_prefix("background ") {
                    // Like `nohup tool & chariox access cover --pid $!`: the shell stays
                    // until `end-shell`, so the process is still a descendant when covered.
                    let mut shell = Command::new("sh")
                        .arg("-c")
                        .arg("\"$0\" kernel_access_background_process --ignored --nocapture --quiet >/dev/null 2>&1 </dev/null & echo $!; read _")
                        .arg(std::env::current_exe().unwrap())
                        .env("CHARIOX_ACCESS_TEST_CLIENT", &root)
                        .env("CHARIOX_ACCESS_TEST_LABEL", label)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .spawn()
                        .unwrap();
                    let mut pid = String::new();
                    std::io::BufReader::new(shell.stdout.as_mut().unwrap())
                        .read_line(&mut pid)
                        .unwrap();
                    println!("ACCESS {}", serde_json::json!({"pid": pid.trim().parse::<u32>().unwrap()}));
                    shells.insert(label.to_owned(), shell);
                } else if let Some(label) = line.strip_prefix("end-shell ") {
                    let mut shell = shells.remove(label).unwrap();
                    drop(shell.stdin.take());
                    shell.wait().unwrap();
                    println!("ACCESS {{\"shell_ended\":true}}");
                } else if line == "child" {
                    // A fresh OS descendant opens its own connection and presents nothing.
                    let child = Command::new(std::env::current_exe().unwrap())
                        .args(["kernel_access_descendant_child", "--ignored", "--nocapture"])
                        .env("CHARIOX_ACCESS_TEST_CLIENT", &root)
                        .output()
                        .unwrap();
                    assert!(
                        child.status.success(),
                        "{}",
                        String::from_utf8_lossy(&child.stderr)
                    );
                    println!("ACCESS {}", serde_json::json!({"descendant": true}));
                } else if line == "second-session" {
                    let (mut second, _) = client_async("ws://localhost/kernel",
                        tokio::net::UnixStream::connect(kernel_access_socket(Path::new(&root))).await.unwrap()).await.unwrap();
                    second.send(Message::Text(frame(serde_json::json!({"GetSessionState":{"session_id":"other-session"}})).to_string().into())).await.unwrap();
                    let state = response(&mut second, "request").await;
                    assert!(state["error"].is_null(), "{state}");
                    second.send(Message::Text(frame(serde_json::json!({"ListSessions":null})).to_string().into())).await.unwrap();
                    let list = response(&mut second, "request").await;
                    let sessions = list["response"]["SessionsListed"]["sessions"].as_array().unwrap();
                    assert_eq!(sessions.len(), 2, "{list}");
                    second.send(Message::Text(frame(serde_json::json!({"AttachToSession":{"session_id":"other-session","client_id":"second-session","capability_level":"FullTerminal"}})).to_string().into())).await.unwrap();
                    let attached = response(&mut second, "request").await;
                    let attachment = attached["response"]["SessionAttached"]["attachment"]["id"].as_str().unwrap();
                    second.send(Message::Text(serde_json::json!({"type":"subscribe","request_id":"second-subscribe","session_id":"other-session","attachment_id":attachment}).to_string().into())).await.unwrap();
                    assert!(response(&mut second, "second-subscribe").await["error"].is_null());
                    println!("ACCESS {{\"second_session\":true}}");
                } else if line == "credential-subscribe" {
                    outbound_credentials::check_subscription(&root).await;
                    println!("ACCESS {{\"credential_subscription\":true}}");
                } else if line == "next-event" {
                    let event = timeout(Duration::from_secs(10), async {
                        loop {
                            match socket.next().await {
                                Some(Ok(Message::Text(text))) => {
                                    let frame: Value = serde_json::from_str(&text).unwrap();
                                    if frame["type"] == "event"
                                        && frame["event"]["event"] == "kernel_resource_changed"
                                    {
                                        break frame;
                                    }
                                }
                                Some(Ok(Message::Ping(payload))) => {
                                    let _ = socket.send(Message::Pong(payload)).await;
                                }
                                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                                    break serde_json::json!({"closed": true});
                                }
                                _ => {}
                            }
                        }
                    })
                    .await
                    .unwrap();
                    println!("ACCESS {event}");
                } else if line.starts_with("watch-resources ") {
                    let value: Value =
                        serde_json::from_str(line.strip_prefix("watch-resources ").unwrap())
                            .unwrap();
                    let expected = value["expected_events"].as_u64().unwrap_or(0) as usize;
                    let frame_value = &value["frame"];
                    let req_id = frame_value["request_id"].as_str().unwrap();
                    socket
                        .send(Message::Text(frame_value.to_string().into()))
                        .await
                        .unwrap();
                    let mut reply = None;
                    let mut events = Vec::new();
                    timeout(Duration::from_secs(15), async {
                        while reply.is_none() || events.len() < expected {
                            match socket.next().await {
                                Some(Ok(Message::Text(text))) => {
                                    let incoming: Value = serde_json::from_str(&text).unwrap();
                                    if incoming["type"] == "response"
                                        && incoming["request_id"] == req_id
                                    {
                                        reply = Some(incoming);
                                    } else if incoming["type"] == "event"
                                        && incoming["event"]["event"] == "kernel_resource_changed"
                                    {
                                        events.push(incoming);
                                    }
                                }
                                Some(Ok(Message::Ping(payload))) => {
                                    let _ = socket.send(Message::Pong(payload)).await;
                                }
                                Some(Ok(_)) => {}
                                other => panic!(
                                    "socket closed while awaiting watch response/events: {other:?}"
                                ),
                            }
                        }
                    })
                    .await
                    .unwrap();
                    println!(
                        "ACCESS {}",
                        serde_json::json!({"response": reply.unwrap(), "events": events})
                    );
                } else if line == "next" {
                    loop {
                        let next = timeout(Duration::from_secs(5), socket.next())
                            .await
                            .unwrap();
                        match next {
                            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                                println!("ACCESS {{\"closed\":true}}");
                                break;
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                let _ = socket.send(Message::Pong(payload)).await;
                            }
                            _ => {}
                        }
                    }
                } else {
                    let mut value: Value = serde_json::from_str(&line).unwrap();
                    if value["request"]["RequestKernelAccess"]["holder_pid"] == 0 {
                        value["request"]["RequestKernelAccess"]["holder_pid"] =
                            std::process::id().into();
                    }
                    socket
                        .send(Message::Text(value.to_string().into()))
                        .await
                        .unwrap();
                    let response =
                        response(&mut socket, value["request_id"].as_str().unwrap()).await;
                    println!("ACCESS {response}");
                }
                std::io::stdout().flush().unwrap();
            }
            for mut child in descendants {
                if child.id() > 1 { let _ = child.kill(); }
                child.wait().unwrap();
            }
        });
}

#[test]
#[ignore = "subprocess entry point"]
fn kernel_access_descendant_child() {
    let Ok(root) = std::env::var("CHARIOX_ACCESS_TEST_CLIENT") else {
        return;
    };
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let (mut socket, _) = client_async("ws://localhost/kernel", tokio::net::UnixStream::connect(kernel_access_socket(Path::new(&root))).await.unwrap()).await.unwrap();
        socket.send(Message::Text(frame(serde_json::json!({"GetSessionState": {"session_id": SESSION}})).to_string().into())).await.unwrap();
        let result = response(&mut socket, "request").await;
        if std::env::var_os("CHARIOX_ACCESS_TEST_KERNEL_CHILD").is_some() {
            assert_eq!(result["error"]["code"], "kernel_access_not_covered", "kernel child inherited: {result}");
            socket.send(Message::Text(frame(serde_json::json!({"RequestKernelAccess":{"holder_pid":std::process::id()}})).to_string().into())).await.unwrap();
            assert!(response(&mut socket, "request").await["error"].is_object());
        } else { assert!(result["error"].is_null(), "{result}"); }
    });
}

/// A process a test shell leaves running in the background. Each file
/// `bg-<label>-go` holds one request (or nothing: read the session) to send;
/// the reply lands in `bg-<label>-result`.
#[test]
#[ignore = "subprocess entry point"]
fn kernel_access_background_process() {
    let (Ok(root), Ok(label)) = (
        std::env::var("CHARIOX_ACCESS_TEST_CLIENT"),
        std::env::var("CHARIOX_ACCESS_TEST_LABEL"),
    ) else {
        return;
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = Path::new(&root);
            let go = root.join(format!("bg-{label}-go"));
            let result = root.join(format!("bg-{label}-result"));
            let started = std::time::Instant::now();
            while kernel_access_socket(root).exists() && started.elapsed() < Duration::from_secs(90)
            {
                if root.join(format!("bg-{label}-exit")).exists() {
                    return;
                }
                let Ok(body) = std::fs::read_to_string(&go) else {
                    sleep(Duration::from_millis(20)).await;
                    continue;
                };
                let _ = std::fs::remove_file(&go);
                let request = if body.trim().is_empty() {
                    serde_json::json!({"GetSessionState": {"session_id": SESSION}})
                } else {
                    serde_json::from_str(&body).unwrap()
                };
                let (mut socket, _) = client_async(
                    "ws://localhost/kernel",
                    tokio::net::UnixStream::connect(kernel_access_socket(root))
                        .await
                        .unwrap(),
                )
                .await
                .unwrap();
                socket
                    .send(Message::Text(frame(request).to_string().into()))
                    .await
                    .unwrap();
                let reply = response(&mut socket, "request").await;
                // Rename so the poller never reads a half-written reply.
                let partial = root.join(format!("bg-{label}-result.partial"));
                std::fs::write(&partial, reply.to_string()).unwrap();
                std::fs::rename(&partial, &result).unwrap();
            }
        });
}

#[test]
#[ignore = "subprocess entry point"]
fn kernel_access_idle_descendant() {
    let Ok(root) = std::env::var("CHARIOX_ACCESS_TEST_CLIENT") else {
        return;
    };
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let root = Path::new(&root);
        let (mut socket, _) = client_async("ws://localhost/kernel", tokio::net::UnixStream::connect(kernel_access_socket(root)).await.unwrap()).await.unwrap();
        socket.send(Message::Text(frame(serde_json::json!({"AttachToSession":{"session_id":SESSION,"client_id":"idle-descendant","capability_level":"FullTerminal"}})).to_string().into())).await.unwrap();
        let attach = response(&mut socket, "request").await;
        let attachment = attach["response"]["SessionAttached"]["attachment"]["id"].as_str().unwrap();
        socket.send(Message::Text(serde_json::json!({"type":"subscribe","request_id":"subscribe","session_id":SESSION,"attachment_id":attachment}).to_string().into())).await.unwrap();
        assert!(response(&mut socket, "subscribe").await["error"].is_null());
        std::fs::write(root.join("descendant-ready"), "ready").unwrap();
        timeout(Duration::from_secs(10), async { loop {
            match socket.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(Message::Ping(data))) => { let _ = socket.send(Message::Pong(data)).await; },
                _ => {},
            }
        }}).await.unwrap();
        std::fs::write(root.join("descendant-closed"), "closed").unwrap();
    });
}

async fn response<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    id: &str,
) -> Value {
    timeout(Duration::from_secs(15), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let frame: Value = serde_json::from_str(&text).unwrap();
                    if frame["type"] == "response" && frame["request_id"] == id {
                        break frame;
                    }
                }
                Some(Ok(Message::Ping(data))) => {
                    socket.send(Message::Pong(data)).await.unwrap();
                }
                Some(Ok(_)) => {}
                other => panic!("socket closed while awaiting response: {other:?}"),
            }
        }
    })
    .await
    .unwrap()
}

fn frame(request: Value) -> Value {
    serde_json::json!({"type":"request", "request_id":"request", "command_id":format!("access-test-{:016x}", rand::random::<u64>()), "request":request})
}

struct Client {
    child: Child,
    input: std::process::ChildStdin,
    output: std::io::BufReader<std::process::ChildStdout>,
    result_line: Vec<u8>,
}

struct NonblockingOutput {
    fd: OwnedFd,
    flags: libc::c_int,
}

impl NonblockingOutput {
    fn new(output: &std::process::ChildStdout) -> std::io::Result<Self> {
        let fd = output.as_fd().try_clone_to_owned()?;
        let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self { fd, flags })
    }
}

impl Drop for NonblockingOutput {
    fn drop(&mut self) {
        if unsafe { libc::fcntl(self.fd.as_raw_fd(), libc::F_SETFL, self.flags) } < 0 {
            let error = std::io::Error::last_os_error();
            if std::thread::panicking() {
                eprintln!("could not restore grant fixture stdout flags: {error}");
            } else {
                panic!("could not restore grant fixture stdout flags: {error}");
            }
        }
    }
}
impl Client {
    fn start(root: &Path) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "kernel_access_client_child",
                "--ignored",
                "--nocapture",
                "--quiet",
            ])
            .env("CHARIOX_ACCESS_TEST_CLIENT", root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut result = Self {
            child,
            input,
            output,
            result_line: Vec::new(),
        };
        loop {
            let mut line = String::new();
            assert_ne!(result.output.read_line(&mut line).unwrap(), 0);
            if line.trim_end().ends_with("ACCESS_READY") {
                break;
            }
        }
        result
    }
    fn send(&mut self, request: Value) {
        writeln!(self.input, "{}", frame(request)).unwrap();
    }
    fn command(&mut self, command: &str) {
        writeln!(self.input, "{command}").unwrap();
    }
    fn read_result_chunk(&mut self) -> std::io::Result<Option<Value>> {
        let bytes = self.output.fill_buf()?;
        if bytes.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "grant fixture holder closed stdout before replying",
            ));
        }
        let newline = bytes.iter().position(|&byte| byte == b'\n');
        let count = newline.map_or(bytes.len(), |index| index + 1);
        self.result_line.extend_from_slice(&bytes[..count]);
        self.output.consume(count);
        if newline.is_none() {
            return Ok(None);
        }
        let line = std::mem::take(&mut self.result_line);
        Ok(line
            .strip_prefix(b"ACCESS ")
            .map(|result| serde_json::from_slice(result).unwrap()))
    }

    fn result(&mut self) -> Value {
        loop {
            if let Some(reply) = self.read_result_chunk().unwrap() {
                return reply;
            }
        }
    }

    async fn early_grant_result(&mut self) -> Value {
        // The duplicate shares the original pipe's open-file flags. Restore
        // them when the popup wins, while keeping any partial line in Client.
        let _nonblocking = NonblockingOutput::new(self.output.get_ref()).unwrap();
        loop {
            match self.read_result_chunk() {
                Ok(Some(reply)) => return reply,
                Ok(None) => tokio::task::yield_now().await,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                    tokio::task::yield_now().await;
                }
                Err(error) => panic!("could not observe the grant fixture holder: {error}"),
            }
        }
    }

    fn request(&mut self, request: Value) -> Value {
        self.send(request);
        self.result()
    }
    fn request_on(&mut self, kernel: &str, request: Value) -> Value {
        let mut frame = frame(request);
        frame["kernel"] = kernel.into();
        writeln!(self.input, "{frame}").unwrap();
        self.result()
    }
    fn request_on_targets(&mut self, targets: Value, request: Value) -> Value {
        let mut frame = frame(request);
        frame["kernel"] = targets;
        writeln!(self.input, "{frame}").unwrap();
        self.result()
    }
    fn cached_request(&mut self, request: Value, command: &str) -> Value {
        let mut frame = frame(request);
        frame["command_id"] = command.into();
        writeln!(self.input, "{frame}").unwrap();
        self.result()
    }
    fn attach(&mut self) -> String {
        let attach = self.request(serde_json::json!({"AttachToSession":{"session_id":SESSION,"client_id":"external-holder", "capability_level":"FullTerminal"}}));
        assert!(attach["error"].is_null(), "{attach}");
        attach["response"]["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap()
            .to_string()
    }
    fn subscribe_on(&mut self, kernel: &str, attachment_id: &str) -> Value {
        writeln!(self.input, "{}", serde_json::json!({"type":"subscribe", "request_id":"subscribe", "session_id":SESSION, "attachment_id":attachment_id, "kernel":kernel})).unwrap();
        self.result()
    }
    fn subscribe(&mut self) {
        let attach = self.request(serde_json::json!({"AttachToSession":{"session_id":SESSION,"client_id":"external-holder", "capability_level":"FullTerminal"}}));
        assert!(attach["error"].is_null(), "{attach}");
        let id = attach["response"]["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap();
        writeln!(self.input, "{}", serde_json::json!({"type":"subscribe", "request_id":"subscribe", "session_id":SESSION, "attachment_id":id})).unwrap();
        let subscribed = self.result();
        assert!(subscribed["error"].is_null(), "{subscribed}");
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if self.child.id() > 1 {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

struct Kernel {
    root: PathBuf,
    child: Child,
    tcp: WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    popups: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
}
impl Kernel {
    async fn start() -> Self {
        Self::start_with_options(false).await
    }
    async fn start_with_options(sudo: bool) -> Self {
        Self::start_with_fixture(sudo, false).await
    }
    async fn start_with_credentials() -> Self {
        Self::start_with_fixture(false, true).await
    }
    async fn start_with_fixture(sudo: bool, credential_session: bool) -> Self {
        Self::start_with_env(sudo, credential_session, &[]).await
    }
    async fn start_with_env(
        sudo: bool,
        credential_session: bool,
        extra_env: &[(&str, &Path)],
    ) -> Self {
        // State follows TMPDIR; the socket uses the same bounded parent as real kernels.
        let root = std::env::temp_dir().join(format!("a{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&root).unwrap();
        // The kernel process is killed at the end, so its test state lives under `root`.
        std::fs::create_dir(root.join("tmp")).unwrap();
        crate::config::validate_local_socket_path(&kernel_access_socket(&root))
            .expect("the test kernel socket path is bounded independently of TMPDIR");
        let mut starting = StartingKernel {
            root: root.clone(),
            child: Some(spawn_contained(
                Command::new(std::env::current_exe().unwrap())
                    .args(["kernel_access_child_server", "--ignored", "--nocapture"])
                    .env("CHARIOX_ACCESS_TEST_ROOT", &root)
                    .env("CHARIOX_ACCESS_TEST_SUDO", if sudo { "1" } else { "0" })
                    .env(
                        "CHARIOX_ACCESS_TEST_CREDENTIAL_SESSION",
                        if credential_session { "1" } else { "0" },
                    )
                    .env("CHARIOX_HOME", root.join("state"))
                    .env("TMPDIR", root.join("tmp"))
                    .env("HOME", root.join("home"))
                    .envs(extra_env.iter().copied())
                    .env_remove("CLAUDE_CONFIG_DIR")
                    .env_remove("CODEX_HOME")
                    .stdout(Stdio::null())
                    .stderr(Stdio::inherit()),
                &root,
            )),
        };
        let addr = starting
            .wait_ready(FIXTURE_START_BUDGET, FIXTURE_READY_BUDGET)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let mut request = format!("ws://{addr}").into_client_request().unwrap();
        request.headers_mut().insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {AUTH}")).unwrap(),
        );
        let (tcp, _) = connect_async(request.clone()).await.unwrap();
        let (mut popups, _) = connect_async(request).await.unwrap();
        popups
            .send(Message::Text(
                serde_json::json!({"type":"subscribe", "request_id":"popups",
            "session_id":"", "attachment_id":"", "subscription_scope":"room_list"})
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        // Requests on another connection must wait until this observer is
        // subscribed, or a grant popup can be published before it is listening.
        let subscribed = response(&mut popups, "popups").await;
        assert!(subscribed["error"].is_null(), "{subscribed}");
        let kernel = Self {
            root,
            child: starting.release(),
            tcp,
            popups,
        };
        timeout(Duration::from_secs(5), async {
            while !kernel_access_socket(&kernel.root).exists() {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        kernel
    }
    async fn request(&mut self, request: Value) -> Value {
        self.tcp
            .send(Message::Text(frame(request).to_string().into()))
            .await
            .unwrap();
        response(&mut self.tcp, "request").await
    }
    async fn cached_request(&mut self, request: Value, command: &str) -> Value {
        let mut frame = frame(request);
        frame["command_id"] = command.into();
        self.tcp
            .send(Message::Text(frame.to_string().into()))
            .await
            .unwrap();
        response(&mut self.tcp, "request").await
    }
    async fn prompts(&mut self) -> Vec<Value> {
        self.prompts_for(SESSION).await
    }
    async fn prompts_for(&mut self, session: &str) -> Vec<Value> {
        // The owner snapshots include active interactions. The popup feed uses this same board.
        let response = self
            .request(serde_json::json!({"GetSessionState":{"session_id":session}}))
            .await;
        assert!(response["error"].is_null(), "{response}");
        response["response"]["SessionState"]["session"]["active_interactions"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }
    async fn access_prompt(&mut self, suffix: &str) -> String {
        self.access_popup(suffix).await["interaction_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    async fn access_popup(&mut self, suffix: &str) -> Value {
        self.access_popup_for_holder(suffix, None).await
    }
    async fn access_popup_for_holder(&mut self, suffix: &str, holder_pid: Option<u32>) -> Value {
        timeout(Duration::from_secs(10), async {
            while let Some(message) = self.popups.next().await {
                if let Ok(Message::Text(text)) = message {
                    let frame: Value = serde_json::from_str(&text).unwrap();
                    let event = &frame["event"];
                    if event["event"] == "passkey_prompts_changed" {
                        for prompt in event["prompts"].as_array().into_iter().flatten() {
                            if let Some(_id) = prompt["interaction_id"]
                                .as_str()
                                .filter(|id| id.ends_with(suffix))
                                .filter(|_| {
                                    holder_pid.is_none_or(|pid| prompt["requester"]["pid"] == pid)
                                })
                            {
                                assert_eq!(
                                    prompt["session_id"],
                                    crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE
                                );
                                let message = prompt["message"].as_str().unwrap();
                                assert!(
                                    message.ends_with("Allow?") || message.ends_with("Extend?"),
                                    "{message}"
                                );
                                return prompt.clone();
                            }
                        }
                    }
                }
            }
            panic!("popup socket closed");
        })
        .await
        .unwrap()
    }
    async fn answer(&mut self, id: &str, passkey: Option<&str>, minutes: Option<u32>) -> Value {
        self.answer_with(id, passkey, minutes.map(|m| m.to_string()))
            .await
    }
    async fn answer_with(
        &mut self,
        id: &str,
        passkey: Option<&str>,
        reply: Option<String>,
    ) -> Value {
        let scope = if id.ends_with("-grant") || id.ends_with("-extension") {
            crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE
        } else {
            SESSION
        };
        self.request(serde_json::json!({"RespondToInteraction": {"session_id":scope, "interaction_id":id, "choice_id":"approve", "passkey":passkey, "custom_reply":reply}})).await
    }
    async fn control(&self, action: &str) {
        let _ = std::fs::remove_file(self.root.join("ack"));
        // Renamed into place: the kernel polls this file, and one that read it
        // between creation and the write took an empty command and dropped it.
        std::fs::write(self.root.join("command.tmp"), action).unwrap();
        std::fs::rename(self.root.join("command.tmp"), self.root.join("command")).unwrap();
        timeout(Duration::from_secs(15), async {
            loop {
                if std::fs::read_to_string(self.root.join("ack")).is_ok_and(|a| a == action) {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the kernel did not acknowledge `{action}` within 15 s"));
    }
}
impl Drop for Kernel {
    fn drop(&mut self) {
        reap_fixture(&mut self.child, &self.root);
    }
}

/// How long the fixture process may take to begin running its test body (exec
/// and dynamic linking under heavy load), then how long it may take to publish
/// its address once it runs. Each phase is measured from its own start.
const FIXTURE_START_BUDGET: Duration = Duration::from_secs(120);
const FIXTURE_READY_BUDGET: Duration = Duration::from_secs(120);

/// The runs of the fixtures this test binary started, by their disposable
/// root.
static FIXTURE_RUNS: std::sync::Mutex<
    std::collections::BTreeMap<PathBuf, crate::runtime::process_resources::Run>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Starts the fixture in a run of this test kernel, as the kernel starts its
/// own (on macOS a session and group of its own), kept by `root` so its
/// reaper ends all it started through the run's record.
fn spawn_contained(command: &mut Command, root: &Path) -> Child {
    let run = crate::runtime::process_resources::Run::new("kernel-access-fixture").unwrap();
    let command = std::mem::replace(command, Command::new("true"));
    let child = crate::process_spawn::spawn_command(command, &run).unwrap();
    FIXTURE_RUNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(root.to_path_buf(), run);
    child
}

/// Whether the fixture exited, observed without reaping it: its run's
/// record decides when it may be reaped (`reap_fixture`).
fn exited_unreaped(child: &Child) -> std::io::Result<bool> {
    let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
    // SAFETY: waitid writes one siginfo_t through a valid pointer.
    if unsafe {
        libc::waitid(
            libc::P_PID,
            child.id() as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: waitid filled the record (si_pid 0: nothing exited).
    Ok(unsafe { info.si_pid() } != 0)
}

/// Stops the fixture process and removes its disposable state: all it
/// started, in any session, ends through its run's record while the fixture
/// is still unreaped, and only then is it reaped.
fn reap_fixture(child: &mut Child, root: &Path) {
    let run = FIXTURE_RUNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(root);
    if let Some(run) = &run {
        run.end();
    }
    // Still this test's unreaped child: its PID is its own.
    let _ = child.kill();
    let _ = child.wait();
    drop(run);
    if let Ok(pid) = std::fs::read_to_string(root.join("descendant-pid")) {
        let fields = pid.split_whitespace().collect::<Vec<_>>();
        if let [pid, start] = fields.as_slice() {
            if let (Ok(pid), Ok(start)) = (pid.parse::<u32>(), start.parse::<u64>()) {
                if pid > 1
                    && pid <= i32::MAX as u32
                    && crate::runtime::kernel_access::process::inspect(pid)
                        .is_ok_and(|(p, _)| p.start == start)
                {
                    unsafe {
                        libc::kill(pid as i32, libc::SIGTERM);
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(kernel_access_socket(root));
    let _ = std::fs::remove_dir_all(root);
}

/// Owns a fixture process until it is ready, so a failed wait or a panic before
/// the `Kernel` exists still reaps the process and its state.
struct StartingKernel {
    root: PathBuf,
    child: Option<Child>,
}
impl StartingKernel {
    /// The address the fixture published, or why it never did.
    async fn wait_ready(
        &mut self,
        start_budget: Duration,
        ready_budget: Duration,
    ) -> Result<String, String> {
        let child = self.child.as_mut().expect("the fixture is still owned");
        let mut started_at = None;
        let spawned = std::time::Instant::now();
        loop {
            if let Ok(addr) = std::fs::read_to_string(self.root.join("ready")) {
                return Ok(addr);
            }
            if exited_unreaped(child).map_err(|error| error.to_string())? {
                return Err("the fixture exited before it was ready".into());
            }
            if started_at.is_none() && self.root.join("started").exists() {
                started_at = Some(std::time::Instant::now());
            }
            match started_at {
                Some(started) if started.elapsed() > ready_budget => {
                    return Err(format!(
                        "the fixture ran for {ready_budget:?} without publishing its address"
                    ));
                }
                None if spawned.elapsed() > start_budget => {
                    return Err(format!(
                        "the fixture did not begin running within {start_budget:?}"
                    ));
                }
                _ => sleep(Duration::from_millis(20)).await,
            }
        }
    }

    fn release(mut self) -> Child {
        self.child.take().expect("the fixture is still owned")
    }
}
impl Drop for StartingKernel {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            reap_fixture(&mut child, &self.root);
        }
    }
}

/// Every OS: a job the fixture started without a session of its own ends with the fixture's run
/// (Linux: its cgroup; macOS: the group the fixture leads).
#[test]
fn reaping_a_fixture_ends_a_job_still_in_its_group() {
    let root = std::env::temp_dir().join(format!("a{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let seconds = 400_000 + std::process::id() % 100_000;
    let mut child = spawn_contained(
        Command::new("sh")
            .arg("-c")
            .arg(format!("sleep {seconds} & exec sleep 600")),
        &root,
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !crate::test_support::detached_sleeper_running(seconds) {
        assert!(std::time::Instant::now() < deadline, "the job should start");
        std::thread::sleep(Duration::from_millis(20));
    }
    reap_fixture(&mut child, &root);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while crate::test_support::detached_sleeper_running(seconds)
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !crate::test_support::detached_sleeper_running(seconds),
        "a job in the fixture's group must end with it"
    );
}

/// Linux: a job in its own session is still in the run; on macOS it escapes.
#[cfg(target_os = "linux")]
#[test]
fn reaping_a_fixture_ends_the_job_its_kernel_detached() {
    let root = std::env::temp_dir().join(format!("a{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let seconds = 300_000 + std::process::id() % 100_000;
    let mut child = spawn_contained(
        Command::new("sh").arg("-c").arg(format!(
            "{}; exec sleep 600",
            crate::test_support::detached_job("/dev/null", seconds)
        )),
        &root,
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !crate::test_support::detached_sleeper_running(seconds) {
        assert!(std::time::Instant::now() < deadline, "the job should start");
        std::thread::sleep(Duration::from_millis(20));
    }
    reap_fixture(&mut child, &root);
    assert!(
        !crate::test_support::detached_sleeper_running(seconds),
        "the job the fixture detached must end with it"
    );
}

#[tokio::test]
async fn a_fixture_that_never_becomes_ready_is_reaped() {
    let root = std::env::temp_dir().join(format!("a{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("started"), "").unwrap();
    let child = spawn_contained(Command::new("sleep").arg("600"), &root);
    let pid = child.id();
    let mut starting = StartingKernel {
        root: root.clone(),
        child: Some(child),
    };
    let error = starting
        .wait_ready(Duration::from_millis(100), Duration::from_millis(200))
        .await
        .expect_err("a fixture that never publishes its address is not ready");
    assert!(error.contains("without publishing its address"), "{error}");
    drop(starting);
    // SAFETY: signal 0 signals nothing; ESRCH: no process holds the PID, not
    // even an unreaped one.
    let reaped = unsafe { libc::kill(pid as libc::pid_t, 0) } != 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    assert!(
        reaped,
        "the timed-out fixture process must be killed and reaped"
    );
    assert!(
        !root.exists(),
        "the fixture's disposable state must be removed"
    );
}

#[tokio::test]
async fn a_fixture_that_exits_before_it_is_ready_fails_fast_and_is_reaped() {
    let root = std::env::temp_dir().join(format!("a{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let child = spawn_contained(&mut Command::new("true"), &root);
    let mut starting = StartingKernel {
        root: root.clone(),
        child: Some(child),
    };
    let error = starting
        .wait_ready(Duration::from_secs(60), Duration::from_secs(60))
        .await
        .expect_err("an exited fixture is not ready");
    assert!(error.contains("exited before it was ready"), "{error}");
    drop(starting);
    assert!(
        !root.exists(),
        "the fixture's disposable state must be removed"
    );
}

async fn grant(kernel: &mut Kernel, holder: &mut Client) -> String {
    grant_for_holder(kernel, holder, 0).await
}

async fn grant_for_holder(kernel: &mut Kernel, holder: &mut Client, holder_pid: u32) -> String {
    holder.send(serde_json::json!({"RequestKernelAccess":{"holder_pid":holder_pid}}));
    let prompt = tokio::select! {
        biased;
        prompt = kernel.access_popup("-grant") => prompt,
        result = holder.early_grant_result() => {
            panic!("grant request returned before owner approval: {}", result["error"]);
        }
    };
    let id = prompt["interaction_id"].as_str().unwrap().to_owned();
    assert!(prompt["requester"]["pid"].is_u64());
    let pid = prompt["requester"]["pid"].as_u64().unwrap();
    // Owner copy names the verified origin (harness or External process + PID)
    // and target scope, never text from the executable path.
    assert_eq!(
        prompt["message"],
        format!("External process (PID {pid}) wants access to all your machines. Allow?")
    );
    assert_eq!(prompt["title"], "External agent access");
    // The popup starts on the kernel default; pre-568 clients read the minutes too.
    assert_eq!(prompt["term"], serde_json::json!({"minutes": 480}));
    assert_eq!(prompt["lifetime_minutes"], 480);
    kernel.control("guest").await;
    let missing = kernel.answer(&id, None, None).await;
    assert!(missing["error"]["message"]
        .as_str()
        .unwrap()
        .contains("PASSKEY_REQUIRED"));
    let wrong = kernel.answer(&id, Some("wrong"), None).await;
    assert!(wrong["error"]["message"]
        .as_str()
        .unwrap()
        .contains("PASSKEY_REJECTED"));
    let approved = kernel.answer(&id, Some(PASSKEY), Some(15)).await;
    assert!(approved["error"].is_null(), "{approved}");
    let result = holder.result();
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(
        result["response"]["KernelAccessGranted"]["grant"]["term"],
        serde_json::json!({"minutes": 15})
    );
    result["response"]["KernelAccessGranted"]["grant"]["grant_id"]
        .as_str()
        .unwrap()
        .into()
}

// MP-08 / MP-10 / MP-11: fail-first on actual Unix admission and terminal projection.
#[tokio::test]
async fn kernel_access_grants_require_structured_requester_identity() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    holder.send(serde_json::json!({"RequestKernelAccess":{"holder_pid":holder.child.id()}}));
    let prompt = kernel.access_popup("-grant").await;
    let expected = crate::runtime::kernel_access::process::inspect(holder.child.id())
        .unwrap()
        .0;
    assert_eq!(prompt["requester"]["pid"], expected.pid);
    assert_eq!(prompt["requester"]["executable"], expected.executable);
    assert_eq!(
        prompt["requester"]["process_start_id"],
        expected.start.to_string()
    );
    assert_eq!(
        prompt["requester"]["process_exec_version"],
        expected.version
    );
    // The test executable is no official provider harness.
    assert!(prompt["requester"].get("provider_harness").is_none());
    let id = prompt["interaction_id"].as_str().unwrap();
    let refused = kernel
        .request(serde_json::json!({"RespondToInteraction":{
            "session_id":"kernel-access", "interaction_id":id, "choice_id":"refuse"
        }}))
        .await;
    assert!(refused["error"].is_null(), "{refused}");
    assert!(holder.result()["error"].is_object());
}

#[tokio::test]
async fn kernel_access_grants_authorize_all_local_sessions_and_refuse_siblings_and_critical() {
    let mut kernel = Kernel::start().await;
    let tcp_request = kernel
        .request(serde_json::json!({"RequestKernelAccess":{ "holder_pid":std::process::id()}}))
        .await;
    assert!(
        tcp_request["error"]["message"]
            .as_str()
            .unwrap()
            .contains("ws+unix://"),
        "{tcp_request}"
    );
    assert!(kernel
        .request(serde_json::json!({"GetSessionState":{"session_id":SESSION}}))
        .await["error"]
        .is_null());
    for header in ["Authorization", "Origin"] {
        let mut request = "ws://localhost/kernel".into_client_request().unwrap();
        request
            .headers_mut()
            .insert(header, HeaderValue::from_static("refused"));
        let stream = tokio::net::UnixStream::connect(kernel_access_socket(&kernel.root))
            .await
            .unwrap();
        let result = client_async(request, stream).await;
        assert!(
            matches!(result, Err(WebSocketError::Http(response)) if response.status() == StatusCode::FORBIDDEN)
        );
    }
    let mut holder = Client::start(&kernel.root);
    let mut sibling = Client::start(&kernel.root);
    let get = serde_json::json!({"GetSessionState":{"session_id":SESSION}});
    assert_eq!(
        sibling.request(get.clone())["error"]["code"],
        "kernel_access_not_covered"
    );
    let forged_holder = sibling
        .request(serde_json::json!({"RequestKernelAccess":{"holder_pid":holder.child.id()}}));
    assert_eq!(
        forged_holder["error"]["code"], "kernel_access_not_covered",
        "{forged_holder}"
    );
    assert_eq!(
        forged_holder["error"]["message"],
        crate::runtime::kernel_access::Refusal::HolderOutside.message()
    );
    let grant_id = grant(&mut kernel, &mut holder).await;
    assert!(holder.request(get.clone())["error"].is_null());
    let own_ref = holder.request(serde_json::json!({"ResolveSession":{"session_ref":"access-s"}}));
    assert!(own_ref["error"].is_null(), "{own_ref}");
    // A sibling presents no credential; knowing the public grant id changes nothing.
    assert_eq!(
        sibling.request(get)["error"]["code"],
        "kernel_access_not_covered"
    );
    holder.command("child");
    assert_eq!(holder.result()["descendant"], true);
    kernel.control("noinherit").await;
    for request in [
        serde_json::json!({"RespondToInteraction":{"session_id":SESSION,"interaction_id":"critical-test","choice_id":"approve","passkey":PASSKEY}}),
        serde_json::json!({"ResolveKernelClientConnection":{"kernel_ref":"remote"}}),
    ] {
        let refused = holder.request(request);
        assert_eq!(
            refused["error"]["code"], "kernel_access_human_only",
            "{refused}"
        );
        assert_eq!(
            refused["error"]["message"],
            crate::runtime::kernel_access::Refusal::HumanOnly.message()
        );
    }
    for request in [
        serde_json::json!({"ResolveSession":{"session_ref":"other-session"}}),
        serde_json::json!({"GetSessionState":{"session_id":"other-session"}}),
        serde_json::json!({"GetDaemonHealth":null}),
        // Row 1501 (tracker#393): an approved agent reads and applies provider updates.
        serde_json::json!({"ListComponentUpdates":{"check_now":false}}),
    ] {
        let result = holder.request(request);
        assert!(result["error"].is_null(), "{result}");
    }
    for change in ["SkipComponentUpdate", "ApplyComponentUpdate"] {
        // An install this kernel does not serve: the request is admitted and nothing installs.
        let result = holder.request(serde_json::json!({
            change: {"install_id":"not-served","expected_available_version":"1.0.0"}
        }));
        assert_eq!(
            result["error"]["code"], "component_install_not_served",
            "{change}: {result}"
        );
    }
    let unfiltered = kernel
        .cached_request(
            serde_json::json!({"ListSessions":null}),
            "terminal-list-cache",
        )
        .await;
    assert_eq!(
        unfiltered["response"]["SessionsListed"]["sessions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let list = holder.cached_request(
        serde_json::json!({"ListSessions":null}),
        "terminal-list-cache",
    );
    assert_eq!(
        list["response"]["SessionsListed"]["sessions"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "{list}"
    );
    kernel.control("notice").await;
    let extension_prompt = kernel.access_popup("-extension").await;
    let extension = extension_prompt["interaction_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        kernel.answer(&extension, None, None).await["error"]["message"]
            .as_str()
            .unwrap()
            .contains("PASSKEY_REQUIRED")
    );
    let extend_copy = extension_prompt["message"].as_str().unwrap();
    let expected_prefix = format!(
        "External process (PID {}): access to all your machines ends in ",
        holder.child.id()
    );
    assert!(
        extend_copy.starts_with(&expected_prefix) && extend_copy.ends_with(" minutes. Extend?"),
        "{extend_copy}"
    );
    // MP-08 / MP-10 / MP-11: identity is OS-established structured metadata.
    let expected = crate::runtime::kernel_access::process::inspect(holder.child.id())
        .unwrap()
        .0;
    assert_eq!(extension_prompt["requester"]["pid"], expected.pid);
    assert_eq!(
        extension_prompt["requester"]["executable"],
        expected.executable
    );
    assert_eq!(
        extension_prompt["requester"]["process_start_id"],
        expected.start.to_string()
    );
    assert_eq!(
        extension_prompt["requester"]["process_exec_version"],
        expected.version
    );
    assert!(kernel.answer(&extension, Some(PASSKEY), Some(45)).await["error"].is_null());
    timeout(Duration::from_secs(5), async {
        loop {
            let listed = kernel
                .request(serde_json::json!({"ListKernelAccessGrants":{}}))
                .await;
            if listed["response"]["KernelAccessGrantsListed"]["grants"][0]["term"]
                == serde_json::json!({"minutes": 45})
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    holder.subscribe();
    let revoke = kernel
        .request(serde_json::json!({"RevokeKernelAccessGrant":{"grant_id":grant_id}}))
        .await;
    assert_eq!(revoke["response"]["KernelAccessRevoked"]["revoked"], 1);
    holder.command("next");
    assert_eq!(holder.result()["closed"], true);
    // A CLI helper can name its OS ancestor. The ancestor also launched the
    // kernel, but the kernel's own agent processes still receive no grant.
    let mut ancestor_requester = Client::start(&kernel.root);
    grant_for_holder(&mut kernel, &mut ancestor_requester, std::process::id()).await;
    kernel.control("kernelchild").await;
    let revoked = kernel
        .request(serde_json::json!({"RevokeKernelAccessGrant":{"grant_id":null}}))
        .await;
    assert_eq!(revoked["response"]["KernelAccessRevoked"]["revoked"], 1);
}

#[tokio::test]
async fn kernel_access_grants_expire_revoke_on_pid_reuse_and_real_rotation() {
    for action in ["expire", "reuse", "rotate"] {
        let mut kernel = Kernel::start().await;
        let mut holder = Client::start(&kernel.root);
        grant(&mut kernel, &mut holder).await;
        holder.subscribe();
        let mut pending = if action == "rotate" {
            let mut client = Client::start(&kernel.root);
            client.send(serde_json::json!({"RequestKernelAccess":{"holder_pid":0}}));
            kernel.access_prompt("-grant").await;
            Some(client)
        } else {
            None
        };
        kernel.control(action).await;
        if let Some(pending) = &mut pending {
            assert!(
                pending.result()["error"].is_object(),
                "rotation failed to cancel pending access"
            );
        }
        holder.command("next");
        assert_eq!(holder.result()["closed"], true, "{action}");
        if action == "expire" {
            // The approved holder itself returns: its access ended; it is not a stranger.
            holder.command("reconnect");
            assert_eq!(holder.result()["reconnected"], true);
            let ended =
                holder.request(serde_json::json!({"GetSessionState":{"session_id":SESSION}}));
            assert_eq!(ended["error"]["code"], "kernel_access_ended", "{ended}");
            assert_eq!(
                ended["error"]["message"],
                crate::runtime::kernel_access::Refusal::EndedExpired.message()
            );
        }
        let mut reconnect = Client::start(&kernel.root);
        assert_eq!(
            reconnect.request(serde_json::json!({"GetSessionState":{"session_id":SESSION}}))
                ["error"]["code"],
            "kernel_access_not_covered"
        );
        let list = kernel
            .request(serde_json::json!({"ListKernelAccessGrants":{}}))
            .await;
        assert!(
            list["response"]["KernelAccessGrantsListed"]["grants"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{action}: {list}"
        );
    }
}

#[tokio::test]
async fn kernel_access_grants_revoke_on_exit_but_survive_session_end() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    holder.command("subscriber");
    assert_eq!(holder.result()["subscriber"], true);
    drop(holder);
    timeout(Duration::from_secs(5), async {
        while !kernel.root.join("descendant-closed").exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let list = kernel
                .request(serde_json::json!({"ListKernelAccessGrants":{}}))
                .await;
            if list["response"]["KernelAccessGrantsListed"]["grants"]
                .as_array()
                .unwrap()
                .is_empty()
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let mut pending = Client::start(&kernel.root);
    pending.send(serde_json::json!({"RequestKernelAccess":{"holder_pid":0}}));
    kernel.access_prompt("-grant").await;
    kernel.control("timeout").await;
    assert!(pending.result()["error"].is_object());
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    holder.subscribe();
    let end = kernel
        .request(serde_json::json!({"EndSession":{"session_id":SESSION}}))
        .await;
    assert!(end["error"].is_null(), "{end}");
    let result =
        holder.request(serde_json::json!({"GetSessionState":{"session_id":"other-session"}}));
    assert!(
        result["error"].is_null(),
        "closing a session revoked local-kernel access: {result}"
    );
}

#[tokio::test]
async fn external_sudo_unix_socket_requires_grant_projects_identity_and_expires_without_terminal() {
    let mut kernel = Kernel::start_with_options(true).await;
    let mut holder = Client::start(&kernel.root);
    let request = serde_json::json!({"RequestKernelSudo":{"agent_id":"access-vault-agent","prompt":"full external\nprompt"}});
    assert!(!holder.request(request.clone())["error"].is_null());
    grant(&mut kernel, &mut holder).await;
    let tcp = kernel.request(request.clone()).await;
    assert!(tcp["error"]["message"]
        .as_str()
        .unwrap()
        .contains("ws+unix://"));
    holder.send(request.clone());
    let popup = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(p) = kernel
                .prompts()
                .await
                .into_iter()
                .find(|p| p["id"].as_str().is_some_and(|id| id.starts_with("sudo:")))
            {
                break p;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let id = popup["id"].as_str().unwrap();
    let message = popup["message"].as_str().unwrap();
    assert_eq!(popup["requester"]["pid"], holder.child.id());
    assert_eq!(popup["sudo_request"]["agent_name"], "access-vault-agent");
    assert_eq!(popup["sudo_request"]["session_name"], "other-session");
    assert_eq!(popup["sudo_request"]["task"], "full external\nprompt");
    assert!(message.contains("full external prompt"));
    let refused = kernel.request(serde_json::json!({"RespondToInteraction":{"session_id":SESSION,"interaction_id":id,"choice_id":"refuse"}})).await;
    assert!(refused["error"].is_null(), "{refused}");
    let refused = holder.result();
    assert_eq!(refused["error"]["code"], "kernel_sudo_refused", "{refused}");
    assert!(refused["error"]["message"]
        .as_str()
        .unwrap()
        .contains("sudo request refused"));
    kernel.tcp.close(None).await.unwrap();
    holder.send(request);
    kernel.control("sudo-timeout").await;
    let expired = holder.result();
    assert_eq!(expired["error"]["code"], "kernel_sudo_expired", "{expired}");
    assert!(
        expired["error"]["message"]
            .as_str()
            .unwrap()
            .contains("sudo request expired"),
        "{expired}"
    );
}

#[tokio::test]
async fn unix_mutation_response_loss_retries_once_with_live_grant_and_refuses_revocation() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    let grant_id = grant(&mut kernel, &mut holder).await;
    let list = serde_json::json!({"ListAgents":{"session_id":SESSION}});
    let before = kernel.request(list.clone()).await;
    let before_count = before["response"]["AgentsListed"]["agents"]
        .as_array()
        .unwrap()
        .len();
    let mutation = serde_json::json!({"SpawnAgent":{
        "session_id":SESSION,"provider":"dev-stub","alias":null,
        "model":null,"effort":null,"worktree_id":null
    }});
    let command_id = "unix-lost-spawn-response";
    let mut outgoing = frame(mutation.clone());
    outgoing["command_id"] = command_id.into();
    holder.command(&format!("write-only {outgoing}"));
    assert_eq!(holder.result()["written"], true);
    // Independently observe the mutation, without reading its Unix response.
    timeout(Duration::from_secs(10), async {
        loop {
            let observed = kernel.request(list.clone()).await;
            if observed["response"]["AgentsListed"]["agents"]
                .as_array()
                .unwrap()
                .len()
                == before_count + 1
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    holder.command("reconnect");
    assert_eq!(holder.result()["reconnected"], true);
    let replayed = holder.cached_request(mutation.clone(), command_id);
    assert!(replayed["error"].is_null(), "{replayed}");
    let again = holder.cached_request(mutation.clone(), command_id);
    assert_eq!(replayed["response"], again["response"]);
    let after = kernel.request(list.clone()).await;
    assert_eq!(
        after["response"]["AgentsListed"]["agents"]
            .as_array()
            .unwrap()
            .len(),
        before_count + 1,
        "a lost response and repeated retries must execute SpawnAgent exactly once"
    );
    kernel
        .request(serde_json::json!({"RevokeKernelAccessGrant":{"grant_id":grant_id}}))
        .await;
    holder.command("reconnect");
    assert_eq!(holder.result()["reconnected"], true);
    assert_eq!(
        holder.cached_request(mutation.clone(), command_id)["error"]["code"],
        "kernel_access_ended"
    );
    // A new grant is a new authority scope, even with the same OS process and ID.
    let fresh_grant = grant(&mut kernel, &mut holder).await;
    assert_ne!(fresh_grant, grant_id);
    let fresh = holder.cached_request(mutation, command_id);
    assert!(fresh["error"].is_null(), "{fresh}");
    assert_ne!(fresh["response"], replayed["response"]);
    let after_fresh = kernel.request(list).await;
    assert_eq!(
        after_fresh["response"]["AgentsListed"]["agents"]
            .as_array()
            .unwrap()
            .len(),
        before_count + 2
    );
}

async fn grant_until_exit(kernel: &mut Kernel, holder: &mut Client) -> Value {
    holder.send(
        serde_json::json!({"RequestKernelAccess":{"holder_pid":0, "term":"until_holder_exits"}}),
    );
    let prompt = kernel.access_popup("-grant").await;
    assert_eq!(prompt["term"], "until_holder_exits", "{prompt}");
    assert!(prompt.get("lifetime_minutes").is_none(), "{prompt}");
    let id = prompt["interaction_id"].as_str().unwrap().to_owned();
    kernel.control("guest").await;
    let approved = kernel
        .answer_with(&id, Some(PASSKEY), Some("until_exit".into()))
        .await;
    assert!(approved["error"].is_null(), "{approved}");
    let result = holder.result();
    assert!(result["error"].is_null(), "{result}");
    result["response"]["KernelAccessGranted"]["grant"].clone()
}

#[tokio::test]
async fn an_idle_until_exit_inbox_ends_without_an_inbound_request() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    let grant = grant_until_exit(&mut kernel, &mut holder).await;
    let subscribed = holder.request(serde_json::json!({"SubscribeEvents":{"targets":[{"kernel":"local","session_id":SESSION}]}}));
    assert!(subscribed["error"].is_null(), "{subscribed}");
    // Let the transport enter its idle sleep; reading the database does not
    // wake it or sweep grants on behalf of this assertion.
    sleep(Duration::from_millis(1200)).await;
    let database = rusqlite::Connection::open(kernel.root.join("control/state.db")).unwrap();
    drop(holder);
    timeout(Duration::from_secs(2), async {
        loop {
            let ended: bool = database.query_row(
                "SELECT EXISTS(SELECT 1 FROM durable_state_events WHERE kind = 'kernel_access.grant' AND subject_id = ?1 AND json_extract(payload_json, '$.outcome') = 'revoked')",
                [grant["grant_id"].as_str().unwrap()],
                |row| row.get(0),
            ).unwrap();
            if ended { break; }
            sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("an idle holder exit must end its inbox within two seconds");
}

// MP-08 / MP-10 / MP-11: the holder can outlive the CLI that asked on its behalf.
// Approving that abandoned popup must not strand the grant lock or another decision.
#[tokio::test]
async fn kernel_access_abandoned_requester_approval_keeps_kernel_responsive() {
    let mut kernel = Kernel::start().await;
    let mut abandoned = Client::start(&kernel.root);
    abandoned.send(serde_json::json!({"RequestKernelAccess":{
        "holder_pid":std::process::id(), "term":"until_holder_exits"
    }}));
    let first = kernel.access_popup("-grant").await;
    drop(abandoned);

    let mut live = Client::start(&kernel.root);
    live.send(serde_json::json!({"RequestKernelAccess":{
        "holder_pid":0, "term":"until_holder_exits"
    }}));
    let second = kernel
        .access_popup_for_holder("-grant", Some(live.child.id()))
        .await;
    timeout(Duration::from_secs(5), async {
        let approved = kernel
            .answer_with(
                first["interaction_id"].as_str().unwrap(),
                Some(PASSKEY),
                Some("until_exit".into()),
            )
            .await;
        assert!(approved["error"].is_null(), "{approved}");
        let list = kernel
            .request(serde_json::json!({"ListKernelAccessGrants":{}}))
            .await;
        assert_eq!(
            list["response"]["KernelAccessGrantsListed"]["grants"],
            serde_json::json!([]),
            "{list}"
        );
        let approved = kernel
            .answer_with(
                second["interaction_id"].as_str().unwrap(),
                Some(PASSKEY),
                Some("until_exit".into()),
            )
            .await;
        assert!(approved["error"].is_null(), "{approved}");
        let result = live.result();
        assert!(result["error"].is_null(), "{result}");
        let list = kernel
            .request(serde_json::json!({"ListKernelAccessGrants":{}}))
            .await;
        assert_eq!(
            list["response"]["KernelAccessGrantsListed"]["grants"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "{list}"
        );
    })
    .await
    .expect("abandoned approval must leave access list and the live approval responsive");
}

// EA2-01 / EA2-02: the until-exit term has no deadline, is listed as such, and
// ends with its holder or a reused PID, like every other grant.
#[tokio::test]
async fn until_exit_grant_has_no_deadline_and_ends_with_its_holder() {
    for action in ["exit", "reuse", "revoke"] {
        let mut kernel = Kernel::start().await;
        let mut holder = Client::start(&kernel.root);
        let grant = grant_until_exit(&mut kernel, &mut holder).await;
        assert_eq!(grant["term"], "until_holder_exits", "{grant}");
        assert!(
            grant.get("expires_at_ms").is_none_or(Value::is_null),
            "{grant}"
        );
        // Passing the deadline of every timed grant leaves it alone.
        kernel.control("expire").await;
        let alive = holder.request(serde_json::json!({"GetSessionState":{"session_id":SESSION}}));
        assert!(alive["error"].is_null(), "{action}: {alive}");
        let list = kernel
            .request(serde_json::json!({"ListKernelAccessGrants":{}}))
            .await;
        let listed = &list["response"]["KernelAccessGrantsListed"]["grants"];
        assert_eq!(listed[0]["term"], "until_holder_exits", "{list}");
        let started = std::time::Instant::now();
        match action {
            "reuse" => kernel.control("reuse").await,
            "revoke" => {
                let revoked = kernel
                    .request(serde_json::json!({"RevokeKernelAccessGrant":{"grant_id":grant["grant_id"]}}))
                    .await;
                assert!(revoked["error"].is_null(), "{revoked}");
                // The approved holder itself returns: its access ended, it is not a stranger.
                holder.command("reconnect");
                assert_eq!(holder.result()["reconnected"], true);
                let ended =
                    holder.request(serde_json::json!({"GetSessionState":{"session_id":SESSION}}));
                assert_eq!(ended["error"]["code"], "kernel_access_ended", "{ended}");
            }
            _ => drop(holder),
        }
        timeout(Duration::from_secs(2), async {
            loop {
                let list = kernel
                    .request(serde_json::json!({"ListKernelAccessGrants":{}}))
                    .await;
                if list["response"]["KernelAccessGrantsListed"]["grants"]
                    .as_array()
                    .unwrap()
                    .is_empty()
                {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{action}: grant outlived its holder by {:?}",
                started.elapsed()
            )
        });
        let mut stranger = Client::start(&kernel.root);
        assert_eq!(
            stranger.request(serde_json::json!({"GetSessionState":{"session_id":SESSION}}))
                ["error"]["code"],
            "kernel_access_not_covered"
        );
    }
}

#[tokio::test]
async fn access_request_refuses_out_of_policy_and_unknown_terms() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    for term in [
        serde_json::json!({"minutes": 0}),
        serde_json::json!({"minutes": 100000}),
        serde_json::json!("forever"),
    ] {
        let refused = holder
            .request(serde_json::json!({"RequestKernelAccess":{"holder_pid":0, "term":term}}));
        assert!(refused["error"].is_object(), "{term}: {refused}");
    }
    // Nothing was left pending by the refusals.
    assert!(kernel
        .request(serde_json::json!({"ListKernelAccessGrants":{}}))
        .await["response"]["KernelAccessGrantsListed"]["grants"]
        .as_array()
        .unwrap()
        .is_empty());
}

// EA2-05 / EA2-12: a heartbeat for attachments says which of them are gone, and a
// subscription on a kernel is decided by the same kernel lookup as a request.
#[tokio::test]
async fn a_heartbeat_reports_the_lapsed_attachments_and_a_machine_subscription_names_its_outcome() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let attachment = holder.attach();
    let beat = holder.request(serde_json::json!({"HeartbeatAttachments":{"attachments":[
        {"session_id":SESSION,"attachment_id":attachment},
        {"session_id":SESSION,"attachment_id":"gone"},
        {"session_id":"other-session","attachment_id":attachment},
    ]}}));
    assert!(beat["error"].is_null(), "{beat}");
    assert_eq!(
        beat["response"]["AttachmentsHeartbeated"]["lapsed"],
        serde_json::json!(["gone", attachment]),
        "{beat}"
    );
    // Row 405: forgetting a kernel only reduces reach, so the owner's agent may; it is never
    // refused as the person's own act (an unknown name fails on its own terms).
    let forget = serde_json::json!({"ForgetGatewayKernel":{"name":"no-such-kernel"}});
    for answered in [
        holder.request(forget.clone()),
        holder.request_on("b3", forget),
    ] {
        assert_ne!(
            answered["error"]["code"], "kernel_access_human_only",
            "{answered}"
        );
    }
    // Pairing carries an admission secret: the person's act at a terminal, locally or on a kernel.
    {
        let request = serde_json::json!({"JoinKernelLink":{"link":"chariox-terminal-pair-v1.x"}});
        let refused = holder.request(request.clone());
        assert_eq!(
            refused["error"]["code"], "kernel_access_human_only",
            "{refused}"
        );
        let refused = holder.request_on("b3", request);
        assert_eq!(
            refused["error"]["code"], "kernel_access_human_only",
            "{refused}"
        );
    }
    let subscribed = holder.subscribe_on("b3", &attachment);
    assert_eq!(
        subscribed["error"]["code"], "kernel_unknown",
        "{subscribed}"
    );
    assert_eq!(subscribed["kernel"], "b3", "{subscribed}");
}

#[tokio::test]
async fn account_kernel_access_requires_live_owner_grant_and_local_enrollment() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    for request in [
        serde_json::json!({"CloudAccountKernels":{"action":"list"}}),
        serde_json::json!({"CloudAccountKernels":{"action":"unlink","target_id":"target-stale"}}),
        serde_json::json!({"CloudAccountKernels":{"action":"undo_unlink","target_id":"target-stale"}}),
    ] {
        let refused = holder.request(request.clone());
        assert_eq!(
            refused["error"]["code"], "kernel_access_not_covered",
            "{refused}"
        );
    }
    grant(&mut kernel, &mut holder).await;
    for request in [
        serde_json::json!({"CloudAccountKernels":{"action":"list"}}),
        serde_json::json!({"CloudAccountKernels":{"action":"unlink","target_id":"target-stale"}}),
        serde_json::json!({"CloudAccountKernels":{"action":"undo_unlink","target_id":"target-stale"}}),
    ] {
        let forwarded = holder.request_on("other-kernel", request.clone());
        assert!(
            forwarded["error"]["message"]
                .as_str()
                .unwrap()
                .contains("directly"),
            "{forwarded}"
        );
        let refused = holder.request(request);
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Sign this kernel in"),
            "{refused}"
        );
    }
}

// A subscription routed to another kernel keeps that kernel's own heartbeat interval, so
// asking for one is refused instead of being dropped without a word.
#[tokio::test]
async fn a_routed_subscription_refuses_a_heartbeat_interval_it_cannot_apply() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let attachment = holder.attach();
    writeln!(
        holder.input,
        "{}",
        serde_json::json!({"type":"subscribe", "request_id":"subscribe", "session_id":SESSION,
            "attachment_id":attachment, "kernel":"b3", "heartbeat_interval_ms":1000})
    )
    .unwrap();
    let refused = holder.result();
    assert_eq!(
        refused["error"]["code"], "heartbeat_interval_not_routable",
        "{refused}"
    );
}

// EA2-07 (target half): a grant holder moves a file in chunks through the kernel,
// reads it back, and a wrong request is told what to do next.
#[tokio::test]
async fn a_grant_holder_moves_a_file_in_chunks_and_a_bad_request_says_what_to_do() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let target = kernel.root.join("moved.bin");
    let path = target.display().to_string();
    let upload_id = uuid::Uuid::new_v4();
    let first = holder.request(serde_json::json!({"WriteKernelFile":{
        "upload_id":upload_id,"path":path,"offset":0,"data_base64":"aGVsbG8g","total_size":11
    }}));
    assert_eq!(
        first["response"]["KernelFileWritten"]["complete"], false,
        "{first}"
    );
    let skipped = holder.request(serde_json::json!({"WriteKernelFile":{
        "upload_id":upload_id,"path":path,"offset":3,"data_base64":"d29ybGQ=","total_size":11
    }}));
    assert_eq!(
        skipped["error"]["code"], "file_offset_mismatch",
        "{skipped}"
    );
    assert!(
        skipped["error"]["message"]
            .as_str()
            .unwrap()
            .contains("continue at offset 6"),
        "{skipped}"
    );
    let last = holder.request(serde_json::json!({"WriteKernelFile":{
        "upload_id":upload_id,"path":path,"offset":6,"data_base64":"d29ybGQ=","total_size":11
    }}));
    assert_eq!(
        last["response"]["KernelFileWritten"]["complete"], true,
        "{last}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"hello world");
    let read =
        holder.request(serde_json::json!({"ReadKernelFile":{"path":path,"offset":6,"length":100}}));
    assert_eq!(
        read["response"]["KernelFileChunk"]["data_base64"], "d29ybGQ=",
        "{read}"
    );
    assert_eq!(read["response"]["KernelFileChunk"]["eof"], true, "{read}");
    let missing = holder.request(serde_json::json!({"StatKernelFile":{"path":"relative.txt"}}));
    assert_eq!(missing["error"]["code"], "file_path_invalid", "{missing}");
    assert!(
        missing["error"]["message"]
            .as_str()
            .unwrap()
            .contains("start it with /"),
        "{missing}"
    );
}

// A grant holder that copies the kernel id from an event record into `--kernel` means the
// kernel it is talking to: the answer is the local one, as when the name is omitted.
#[tokio::test]
async fn naming_this_kernels_own_id_is_the_local_kernel() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let status = holder.request(serde_json::json!({"RelayStatus":{}}));
    let own = status["response"]["RelayStatus"]["status"]["daemon_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{status}"))
        .to_string();
    let local = holder.request_on(
        &own,
        serde_json::json!({"GetSessionState":{"session_id":SESSION}}),
    );
    assert!(local["error"].is_null(), "{local}");
    assert!(local["kernel"].is_null(), "answered locally: {local}");
    assert!(
        local["response"]["SessionState"].is_object(),
        "the session state of this kernel: {local}"
    );
}

// A grant holder names several kernels, or all of them: the answer is one entry per kernel, each
// with its own outcome, never one error for the whole request.
#[tokio::test]
async fn a_request_to_several_kernels_answers_one_entry_per_kernel() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let request = serde_json::json!({"GetSessionState":{"session_id":SESSION}});

    let several = holder.request_on_targets(serde_json::json!(["b3", "c4"]), request.clone());
    assert!(several["error"].is_null(), "{several}");
    assert!(
        several["kernel"].is_null(),
        "no single kernel answered: {several}"
    );
    let results = several["response"]["GatewayFanOut"]["results"]
        .as_array()
        .unwrap_or_else(|| panic!("{several}"));
    assert_eq!(results.len(), 2, "{several}");
    for (entry, name) in results.iter().zip(["b3", "c4"]) {
        assert_eq!(entry["kernel"], name, "{entry}");
        assert_eq!(entry["outcome"], "failed", "{entry}");
        assert_eq!(entry["error"]["code"], "kernel_unknown", "{entry}");
    }

    let all = holder.request_on_targets(serde_json::json!("all"), request.clone());
    assert!(all["error"].is_null(), "{all}");
    assert_eq!(
        all["response"]["GatewayFanOut"]["results"],
        serde_json::json!([]),
        "a kernel with no relay has no other kernels"
    );

    for bad in [serde_json::json!([]), serde_json::json!(["all", "b3"])] {
        let refused = holder.request_on_targets(bad, request.clone());
        assert_eq!(refused["error"]["code"], "invalid_request", "{refused}");
    }
}

// EA2-04 / EA2-10 (origin half): a request that names a kernel is decided by the
// local kernel first. Unknown kernels and human-only shapes end here, with a
// definitive code, before anything leaves the kernel; nothing falls back to local.
#[tokio::test]
async fn machine_requests_are_decided_locally_before_any_machine_is_reached() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let listed = holder.request(serde_json::json!({"ListGatewayKernels":{}}));
    assert!(listed["error"].is_null(), "{listed}");
    assert!(listed["kernel"].is_null(), "{listed}");
    assert_eq!(
        listed["response"]["GatewayKernelsListed"]["kernels"],
        serde_json::json!([]),
        "a kernel with no relay has no kernels"
    );
    let unknown = holder.request_on(
        "b3",
        serde_json::json!({"GetSessionState":{"session_id":SESSION}}),
    );
    assert_eq!(unknown["error"]["code"], "kernel_unknown", "{unknown}");
    assert_eq!(
        unknown["kernel"], "b3",
        "the answer names the kernel it concerns: {unknown}"
    );
    assert!(
        unknown["response"].is_null(),
        "never answered locally: {unknown}"
    );
    let passkey = holder.request_on(
        "b3",
        serde_json::json!({"RespondToInteraction":{"session_id":SESSION,"interaction_id":"i","choice_id":"approve","passkey":PASSKEY}}),
    );
    assert_eq!(
        passkey["error"]["code"], "kernel_access_human_only",
        "{passkey}"
    );
    let relay = holder.request_on(
        "b3",
        serde_json::json!({"ConfigureRelay":{"relay_url":"wss://elsewhere.invalid","relay_token":null}}),
    );
    assert_eq!(
        relay["error"]["code"], "kernel_access_human_only",
        "{relay}"
    );
    // A stranger gets no kernel reach: the grant is the only door.
    let mut stranger = Client::start(&kernel.root);
    let refused = stranger.request_on(
        "b3",
        serde_json::json!({"GetSessionState":{"session_id":SESSION}}),
    );
    assert_eq!(
        refused["error"]["code"], "kernel_access_not_covered",
        "{refused}"
    );
}

// EA2-10: a grant request that names a kernel is a gateway request, never a
// local grant request: it raises no popup here and is human-only for a holder.
// EA2-26: kernel routing, which carries the outside event requests to other kernels, belongs to
// the local grant holder; a token-authenticated TCP terminal is refused before any kernel is named.
#[tokio::test]
async fn a_token_terminal_cannot_route_requests_or_event_subscriptions_to_another_kernel() {
    let mut kernel = Kernel::start().await;
    // An ordinary request that names another kernel gets no answer from this one.
    for (request_id, request) in [
        ("routed", serde_json::json!({"GetEventSubscription":{}})),
        ("routed-list", serde_json::json!({"ListSessions":null})),
    ] {
        let mut routed = frame(request);
        routed["kernel"] = "b3".into();
        routed["request_id"] = request_id.into();
        kernel
            .tcp
            .send(Message::Text(routed.to_string().into()))
            .await
            .unwrap();
        let refused = response(&mut kernel.tcp, request_id).await;
        assert_eq!(
            refused["error"]["code"], "kernel_not_available",
            "{refused}"
        );
        assert!(refused["response"].is_null(), "{refused}");
    }
    let subscribe = serde_json::json!({"type":"subscribe", "request_id":"routed-subscribe", "kernel":"b3",
        "session_id":SESSION, "attachment_id":"", "subscription_scope":"session"});
    kernel
        .tcp
        .send(Message::Text(subscribe.to_string().into()))
        .await
        .unwrap();
    let refused = response(&mut kernel.tcp, "routed-subscribe").await;
    assert_eq!(
        refused["error"]["code"], "kernel_not_available",
        "{refused}"
    );
}

#[tokio::test]
async fn a_grant_request_naming_a_machine_is_not_a_local_grant_request() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let again = holder.request_on(
        "b3",
        serde_json::json!({"RequestKernelAccess":{"holder_pid":0}}),
    );
    assert_eq!(
        again["error"]["code"], "kernel_access_human_only",
        "{again}"
    );
    let mut stranger = Client::start(&kernel.root);
    let asked = stranger.request_on(
        "b3",
        serde_json::json!({"RequestKernelAccess":{"holder_pid":0}}),
    );
    assert_eq!(
        asked["error"]["code"], "kernel_access_not_covered",
        "{asked}"
    );
}

// EA2-19: a request that does not parse tells the agent what the kernel expected,
// instead of "details are available only in the host terminal".
#[tokio::test]
async fn a_malformed_request_explains_itself_to_the_grant_holder() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let refused = holder.request(serde_json::json!({"CreateSessoin": {"workspace_id": "/tmp"}}));
    assert_eq!(refused["error"]["code"], "invalid_request", "{refused}");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("unknown request type `CreateSessoin`")
            && message.contains("update the Chariox client or kernel"),
        "{message}"
    );
    assert_eq!(refused["error"]["retryable"], false);

    let malformed = holder.request(serde_json::json!({"CreateSession": {}}));
    assert_eq!(malformed["error"]["code"], "invalid_request", "{malformed}");
    let message = malformed["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("CreateSession") && message.contains("missing field"),
        "{message}"
    );
}

// EA2-06: a grant holder learns what is wrong with its terminal (an id it sent) from the
// terminal service's own sentence, through the real socket, instead of "details are
// available only in the host terminal".
#[tokio::test]
async fn an_unknown_terminal_is_explained_to_the_grant_holder() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let refused = holder.request(serde_json::json!({"RoomTerminal": {
        "session_id": SESSION,
        "operation": {"operation": "snapshot", "terminal_id": "t-missing"}
    }}));
    let message = refused["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("this Room has no terminal `t-missing`"),
        "{refused}"
    );
    assert_eq!(refused["error"]["code"], "terminal_refused", "{refused}");
}

// A request the kernel runs and refuses reaches the grant holder in the kernel's own words,
// so the agent (and the owner reading its report) learns what to do next, not that the
// reason is kept in a terminal.
#[tokio::test]
async fn a_refused_request_tells_the_grant_holder_why() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let refused = holder.request(serde_json::json!({"CreateSession": {
        "workspace_id": "/tmp",
        "worktree_id": "/tmp",
        "metaagent": true,
        "agent_defaults": {"provider": "claude", "model": PROJECT_TEST_MODEL, "effort": "low"}
    }}));
    let error = &refused["error"];
    let message = error["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("create a regular session and send `/meta <task>`"),
        "{refused}"
    );
    assert!(!message.contains("host terminal"), "{refused}");
    assert_eq!(error["code"], "local_transport_error", "{refused}");
}

// A kernel whose default Project is archived refuses CreateSession for an outside agent
// with the reason and the next step, not "details are available only in the host terminal".
#[tokio::test]
async fn an_archived_default_project_is_explained_to_the_grant_holder() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let workspace = kernel.root.join("project-workspace");
    std::fs::create_dir(&workspace).unwrap();
    let request = serde_json::json!({"CreateSession": {
        "workspace_id": workspace, "worktree_id": workspace,
        "agent_defaults": {"provider": "claude", "model": PROJECT_TEST_MODEL, "effort": "low"}
    }});
    let created = kernel.request(request.clone()).await;
    let project_id = created["response"]["SessionCreated"]["session"]["project_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{created}"))
        .to_string();
    let archived = kernel
        .request(serde_json::json!({"ArchiveProject": {"project_id": project_id}}))
        .await;
    assert!(archived["error"].is_null(), "{archived}");
    let refused = holder.request(request);
    let message = refused["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains(&format!(
            "default project `{project_id}` is archived; restore it before creating a session"
        )),
        "{refused}"
    );
    assert!(!message.contains("host terminal"), "{refused}");
    assert!(
        !message.contains(kernel.root.to_str().unwrap()),
        "no host path reaches the caller: {refused}"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: revocation may deliver only its final control record.
#[tokio::test]
async fn outside_unix_wait_delivers_subscription_ended_after_revoke() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    let grant_id = grant(&mut kernel, &mut holder).await;
    let subscribed=holder.request(serde_json::json!({"SubscribeEvents":{"targets":[{"kernel":"local","session_id":SESSION}]}}));
    assert!(
        subscribed["error"].is_null(),
        "subscription failed: {subscribed}"
    );
    // The decision open before this subscribe is already told (cursor 1); wait past it.
    holder.send(serde_json::json!({"WaitEvents":{"since":1,"timeout_ms":30000}}));
    sleep(Duration::from_millis(200)).await;
    let revoked = kernel
        .request(serde_json::json!({"RevokeKernelAccessGrant":{"grant_id":grant_id}}))
        .await;
    assert!(revoked["error"].is_null());
    let response = timeout(
        Duration::from_secs(2),
        tokio::task::spawn_blocking(move || holder.result()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        response["response"]["EventsListed"]["timed_out"], false,
        "{response}"
    );
    assert_eq!(
        response["response"]["EventsListed"]["events"][0]["type"], "subscription_ended",
        "{response}"
    );
    assert_eq!(
        response["response"]["EventsListed"]["events"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// One request on the holder's socket, answered or reported as a hang.
async fn answered_within(holder: Client, request: Value) -> (Client, Value) {
    timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || {
            let mut holder = holder;
            let answer = holder.request(request);
            (holder, answer)
        }),
    )
    .await
    .expect("the request hung after the grant expired")
    .unwrap()
}

// MP-08 / MP-10 / MP-11: the extension notice follows the expiry the owner was
// shown, not only the monotonic clock that stops while the host sleeps.
#[tokio::test]
async fn the_extension_notice_follows_the_displayed_expiry_after_host_sleep() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    kernel.control("slept").await;
    let prompt = kernel.access_popup("-extension").await;
    assert_eq!(
        prompt["message"],
        format!(
            "External process (PID {}): access to all your machines ends in 4 minutes. Extend?",
            holder.child.id()
        )
    );
}

// MP-08 / MP-10: the grant's own deadline passes while nothing asks the kernel
// to sweep. A wait in flight ends, and the holder's next event request of every
// kind is refused as ended: it neither hangs nor sees an event.
#[tokio::test]
async fn every_event_request_is_refused_as_ended_after_a_real_grant_expiry() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let subscribed=holder.request(serde_json::json!({"SubscribeEvents":{"targets":[{"kernel":"local","session_id":SESSION}]}}));
    assert!(subscribed["error"].is_null(), "{subscribed}");
    // The decision open before this subscribe is already told (cursor 1); wait past it.
    holder.send(serde_json::json!({"WaitEvents":{"since":1,"timeout_ms":30000}}));
    sleep(Duration::from_millis(200)).await;
    kernel.control("expire-soon").await;
    let waited = timeout(
        Duration::from_secs(8),
        tokio::task::spawn_blocking(move || (holder.result(), holder)),
    )
    .await
    .expect("the wait hung past the grant's deadline")
    .unwrap();
    let (waited, mut holder) = waited;
    assert_eq!(
        waited["response"]["EventsListed"]["events"][0]["type"], "subscription_ended",
        "{waited}"
    );
    holder.command("reconnect");
    assert_eq!(holder.result()["reconnected"], true);
    for request in [
        serde_json::json!({"SubscribeEvents":{"targets":[{"kernel":"local","session_id":SESSION}]}}),
        serde_json::json!({"WaitEvents":{"timeout_ms":30000}}),
        serde_json::json!({"AckEvents":{"cursor":0}}),
        serde_json::json!({"ListEvents":{}}),
        serde_json::json!({"GetEventSubscription":{}}),
        serde_json::json!({"UnsubscribeEvents":{"all":true}}),
    ] {
        let (back, answer) = answered_within(holder, request.clone()).await;
        holder = back;
        assert_eq!(
            answer["error"]["code"], "kernel_access_ended",
            "{request}: {answer}"
        );
        assert!(answer["response"].is_null(), "{request}: {answer}");
    }
}

#[test]
fn outside_events_use_their_own_ledger_instead_of_transport_cache() {
    for value in [
        serde_json::json!({"SubscribeEvents":{"targets":[{"kernel":"local","session_id":SESSION}]}}),
        serde_json::json!({"UnsubscribeEvents":{"all":true}}),
        serde_json::json!({"GetEventSubscription":{}}),
        serde_json::json!({"ListEvents":{}}),
        serde_json::json!({"WaitEvents":{"timeout_ms":100}}),
        serde_json::json!({"AckEvents":{"cursor":0}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
        assert!(!request_is_cacheable(&request));
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: event refusals are kernel constants with next steps.
#[tokio::test]
async fn outside_unix_invalid_target_has_an_actionable_error() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    let response=holder.request(serde_json::json!({"SubscribeEvents":{"targets":[{"kernel":"local","session_id":"missing-session"}]}}));
    assert_eq!(
        response["error"]["code"], "events_refused",
        "event target errors must keep their public code"
    );
    assert!(response["error"]["message"]
        .as_str()
        .unwrap()
        .contains("ListSessions"));
}

// Row 1046: a program under a granted holder can subscribe to kernel_resources and send
// WatchKernelResources under the same grant as requests, while per-resource policy,
// stranger refusal, and grant revocation stay fail-closed.
#[tokio::test]
async fn granted_holder_can_subscribe_and_watch_kernel_resources_on_local_socket() {
    let mut kernel = Kernel::start().await;
    // Uncovered stranger is still refused kernel_access_not_covered.
    let mut stranger = Client::start(&kernel.root);
    stranger.command(
        &serde_json::json!({
            "type": "subscribe",
            "request_id": "sub-stranger",
            "session_id": "__kernel_resources__",
            "attachment_id": "stranger-watch",
            "subscription_scope": "kernel_resources",
            "resume_from_event_id": null
        })
        .to_string(),
    );
    let refused = stranger.result();
    assert_eq!(
        refused["error"]["code"], "kernel_access_not_covered",
        "{refused}"
    );

    let mut holder = Client::start(&kernel.root);
    let grant_id = grant(&mut kernel, &mut holder).await;

    // Row 623 permits metadata, never a direct credential read under a grant.
    let denied = holder.request(serde_json::json!({"GetCredential":{"id":"fixture-entry"}}));
    assert_eq!(denied["error"]["code"], "kernel_access_human_only");

    // WatchKernelResources before subscribing is refused with kernel_resources_subscription_required.
    let unwatched = holder.request(serde_json::json!({
        "WatchKernelResources": {
            "subscription_request_id": "sub-1",
            "watches": [{"resource": "vault_status", "params": {}, "known_revision": null}]
        }
    }));
    assert_eq!(
        unwatched["error"]["code"], "kernel_resources_subscription_required",
        "{unwatched}"
    );

    // Subscribing to kernel_resources under the active grant succeeds.
    holder.command(
        &serde_json::json!({
            "type": "subscribe",
            "request_id": "sub-1",
            "session_id": "__kernel_resources__",
            "attachment_id": "holder-watch",
            "subscription_scope": "kernel_resources",
            "resume_from_event_id": null
        })
        .to_string(),
    );
    let subscribed = holder.result();
    assert!(subscribed["error"].is_null(), "{subscribed}");
    assert_eq!(subscribed["response"]["ok"], true, "{subscribed}");

    // The metadata watch follows ListCredentials. Owner view remains user-domain only.
    let watch_cmd = serde_json::json!({
        "expected_events": 3,
        "frame": {
            "type": "request",
            "request_id": "watch-1",
            "command_id": "watch-1",
            "request": {
                "WatchKernelResources": {
                    "subscription_request_id": "sub-1",
                    "watches": [
                        {"resource": "vault_status", "params": {}, "known_revision": null},
                        {"resource": "person_inbox", "params": {}, "known_revision": null},
                        {"resource": "vault_entries", "params": {}, "known_revision": null},
                        {"resource": "owner_view", "params": {}, "known_revision": null}
                    ]
                }
            }
        }
    });
    holder.command(&format!("watch-resources {watch_cmd}"));
    let watched = holder.result();
    let reply = &watched["response"];
    assert!(reply["error"].is_null(), "{reply}");
    let refused = reply["response"]["KernelResourcesWatched"]["refused"]
        .as_array()
        .expect("refused array");
    assert_eq!(refused.len(), 1, "{reply}");
    assert!(
        refused
            .iter()
            .any(|item| item["resource"] == "owner_view"
                && item["code"] == "user_domain_not_granted"),
        "{reply}"
    );
    let events = watched["events"].as_array().expect("snapshot events");
    assert_eq!(events.len(), 3, "{watched}");
    let entries = events
        .iter()
        .find(|ev| ev["event"]["resource"] == "vault_entries")
        .expect("metadata watch");
    assert!(entries["event"]["body"]["snapshot"]["data"]["credentials"].is_array());
    for expected_resource in ["vault_status", "person_inbox", "vault_entries"] {
        assert!(
            events.iter().any(|ev| {
                ev["event"]["resource"] == expected_resource
                    && ev["event"]["body"]["snapshot"]["data"].is_object()
            }),
            "missing snapshot for {expected_resource}: {watched}"
        );
    }

    // Triggering a live Vault unlock pushes a live kernel_resource_changed snapshot over Unix.
    let unlocked = kernel
        .request(serde_json::json!({
            "UnlockCredentialVault": {
                "passphrase": PASSKEY,
                "duration": {"kind": "minutes", "minutes": 5},
                "surface": "terminal"
            }
        }))
        .await;
    assert!(unlocked["error"].is_null(), "{unlocked}");
    holder.command("next-event");
    let pushed = holder.result();
    assert_eq!(pushed["event"]["resource"], "vault_status", "{pushed}");
    assert_eq!(
        pushed["event"]["body"]["snapshot"]["data"]["status"]["unlocked"], true,
        "{pushed}"
    );

    // Revoking the grant ends the subscription immediately.
    let revoked = kernel
        .request(serde_json::json!({"RevokeKernelAccessGrant": {"grant_id": grant_id}}))
        .await;
    assert!(revoked["error"].is_null(), "{revoked}");
    holder.command("next");
    assert_eq!(holder.result()["closed"], true);
}

#[tokio::test]
async fn closing_kernel_resources_subscription_does_not_detach_live_room_attachment() {
    let mut kernel = Kernel::start().await;
    // Create a live terminal attachment on SESSION.
    let attached = kernel
        .request(serde_json::json!({
            "AttachToSession": {
                "session_id": SESSION,
                "client_id": "live-room-terminal",
                "capability_level": "FullTerminal"
            }
        }))
        .await;
    assert!(attached["error"].is_null(), "{attached}");
    let live_attachment_id = attached["response"]["SessionAttached"]["attachment"]["id"]
        .as_str()
        .expect("live attachment id")
        .to_owned();

    // A granted external holder subscribes to kernel_resources naming that live attachment_id,
    // then closes its socket.
    let mut holder = Client::start(&kernel.root);
    let _grant_id = grant(&mut kernel, &mut holder).await;
    holder.command(
        &serde_json::json!({
            "type": "subscribe",
            "request_id": "sub-live-att",
            "session_id": "__kernel_resources__",
            "attachment_id": live_attachment_id,
            "subscription_scope": "kernel_resources",
            "resume_from_event_id": null
        })
        .to_string(),
    );
    let subscribed = holder.result();
    assert!(subscribed["error"].is_null(), "{subscribed}");
    assert_eq!(subscribed["response"]["ok"], true, "{subscribed}");

    // Closing the resource-feed connection must NOT detach the Room's live terminal attachment.
    drop(holder);
    tokio::time::sleep(Duration::from_millis(150)).await;

    let state = kernel
        .request(serde_json::json!({
            "GetSessionState": { "session_id": SESSION }
        }))
        .await;
    assert!(state["error"].is_null(), "{state}");
    assert_eq!(
        state["response"]["SessionState"]["session"]["connected_cli_count"], 1,
        "closing a kernel_resources feed must leave the live Room attachment connected: {state}"
    );
    let detached = kernel
        .request(serde_json::json!({
            "DetachFromSession": { "attachment_id": live_attachment_id }
        }))
        .await;
    assert!(
        detached["error"].is_null(),
        "live Room attachment `{live_attachment_id}` must still be attached after closing kernel_resources feed: {detached}"
    );
}

// Row 1044: a live second holder's `--no-wait` request while another grant is
// active must register its Person Inbox access card before returning `pending`,
// remain visible while the second holder lives, and transition to `granted`
// when approved.
#[tokio::test]
async fn live_second_holder_no_wait_raises_inbox_card_while_another_grant_is_active() {
    let mut kernel = Kernel::start().await;
    let mut holder1 = Client::start(&kernel.root);
    let grant1_id = grant(&mut kernel, &mut holder1).await;

    let mut holder2 = Client::start(&kernel.root);
    let holder2_pid = holder2.child.id();
    let pending = holder2.request(serde_json::json!({
        "RequestKernelAccess": {
            "holder_pid": holder2_pid,
            "no_wait": true,
            "reason": "second live holder"
        }
    }));
    assert!(pending["error"].is_null(), "{pending}");
    assert_eq!(
        pending["response"]["KernelAccessStatus"]["status"]["state"], "pending",
        "{pending}"
    );
    assert_eq!(
        pending["response"]["KernelAccessStatus"]["status"]["holder_pid"], holder2_pid,
        "{pending}"
    );

    // Zero sleep / zero polling: the card must already be in GetPersonInbox
    // when --no-wait returns pending, even while holder1's grant is active.
    let inbox = kernel
        .request(serde_json::json!({"GetPersonInbox": {}}))
        .await;
    assert!(inbox["error"].is_null(), "{inbox}");
    let cards = inbox["response"]["PersonInbox"]["cards"]
        .as_array()
        .expect("PersonInbox cards array");
    let card = cards
        .iter()
        .find(|card| {
            card["session_id"] == crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE
                && card["card_id"]
                    .as_str()
                    .is_some_and(|id| id.ends_with("-grant"))
                && card["body"]["needs_you"]["interaction"]["requester"]["pid"] == holder2_pid
        })
        .unwrap_or_else(|| {
            panic!(
                "expected second holder (pid {holder2_pid}) access card immediately in PersonInbox: {inbox}"
            )
        });
    let card_id = card["card_id"].as_str().unwrap().to_owned();

    // Approving holder2's card must grant holder2 while keeping holder1's grant active.
    let approved = kernel.answer(&card_id, Some(PASSKEY), Some(15)).await;
    assert!(approved["error"].is_null(), "{approved}");

    let granted_status = timeout(Duration::from_secs(5), async {
        loop {
            let status = holder2.request(serde_json::json!({
                "GetKernelAccessStatus": {"holder_pid": holder2_pid}
            }));
            assert!(status["error"].is_null(), "{status}");
            if status["response"]["KernelAccessStatus"]["status"]["state"] == "granted" {
                break status;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("second holder did not transition to granted after owner approval");
    let grant2_id = granted_status["response"]["KernelAccessStatus"]["status"]["grant"]["grant_id"]
        .as_str()
        .expect("second holder grant_id")
        .to_owned();
    assert_ne!(grant2_id, grant1_id);

    let list = kernel
        .request(serde_json::json!({"ListKernelAccessGrants": {}}))
        .await;
    assert!(list["error"].is_null(), "{list}");
    let grant_ids: Vec<&str> = list["response"]["KernelAccessGrantsListed"]["grants"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["grant_id"].as_str())
        .collect();
    assert!(
        grant_ids.contains(&grant1_id.as_str()) && grant_ids.contains(&grant2_id.as_str()),
        "both grants must be active: {list}"
    );
}
