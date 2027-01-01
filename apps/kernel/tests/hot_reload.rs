// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! EA2-86: a planned in-place upgrade (hot reload, SIGUSR2) keeps a running
//! terminal command alive, and its output continues at the same offsets; a
//! running agent turn continues in the same provider process.
#![cfg(unix)]

#[path = "hot_reload/held_jobs.rs"]
mod held_jobs;

#[path = "hot_reload/local_jobs.rs"]
mod local_jobs;

#[path = "hot_reload/steered_tool_history.rs"]
mod steered_tool_history;

#[path = "hot_reload/decision_restart.rs"]
mod decision_restart;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use chariox_kernel_base::test_temp_dir::TestTempDir;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Tests run in parallel threads: a program file being written must not be
/// open in a child another thread forks meanwhile, or exec fails with ETXTBSY.
static PROGRAM_FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Installs `program` at `installed` the way an upgrade does: write aside, rename over.
fn install(write: impl FnOnce(&Path), installed: &Path) {
    let _files = PROGRAM_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let staged = installed.with_extension("new");
    write(&staged);
    std::fs::set_permissions(&staged, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::rename(&staged, installed).unwrap();
}

/// Installs the program the upgrade swaps in: a copy of the running one, or
/// the build `CHARIOX_HOT_RELOAD_UPGRADE_TO` names (with
/// `CHARIOX_HOT_RELOAD_KERNEL` the previous release hands over to this build).
/// The new program is a small wrapper when the run keeps the handover
/// document it receives (`CHARIOX_HOT_RELOAD_CAPTURE`, a path) or damages one
/// agent's part of it (`corruption`): it changes the document before
/// the real program reads it, as a release that wrote it differently would.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Corruption {
    None,
    /// One Codex agent's part of the document cannot be read.
    CodexPart,
    /// The document is of a format this program does not read.
    WholeDocument,
}

fn install_next_program(installed: &Path, corruption: Corruption) {
    let upgrade_to = std::env::var_os("CHARIOX_HOT_RELOAD_UPGRADE_TO").map(PathBuf::from);
    let capture = std::env::var_os("CHARIOX_HOT_RELOAD_CAPTURE").map(PathBuf::from);
    if upgrade_to.is_none() && capture.is_none() && corruption == Corruption::None {
        install(
            |staged| {
                std::fs::copy(installed, staged).unwrap();
            },
            installed,
        );
        return;
    }
    let real = installed.with_file_name("chariox-kernel-next");
    install(
        |staged| {
            std::fs::copy(upgrade_to.as_deref().unwrap_or(installed), staged).unwrap();
        },
        &real,
    );
    let mut wrapper = String::from("#!/bin/sh\nif [ -n \"$CHARIOX_HANDOVER\" ]; then\n:\n");
    if corruption == Corruption::WholeDocument {
        // Capture the pre-corruption handover and its inherited descriptor targets before
        // forcing a whole-document refusal so the test can verify every workload and fd ended.
        let captured = installed.with_file_name("whole-document-handover.json");
        let captured_fds = installed.with_file_name("whole-document-fds.json");
        let helper = installed.with_file_name("whole-document-corrupt.py");
        std::fs::write(
            &helper,
            r#"import json, os, sys
path, out_doc, out_fds = sys.argv[1], sys.argv[2], sys.argv[3]
with open(path) as fh:
    document = json.load(fh)
with open(out_doc, "w") as fh:
    json.dump(document, fh)
fds = []
for key in ("credentials_fd", "vault_fd", "local_ui_sessions_fd"):
    if isinstance(document.get(key), int):
        fds.append(document[key])
for part in document.get("terminals", []):
    master = (part.get("pty") or {}).get("master_fd")
    if isinstance(master, int):
        fds.append(master)
for part in document.get("providers", []):
    claude = part.get("process", {}).get("claude")
    if isinstance(claude, dict):
        for k in ("stdin", "stdout", "stderr"):
            if isinstance(claude.get(k), int):
                fds.append(claude[k])
    codex = part.get("process", {}).get("codex")
    if isinstance(codex, dict):
        for v in (
            codex.get("pty", {}).get("master_fd"),
            codex.get("turn", {}).get("connection"),
        ):
            if isinstance(v, int):
                fds.append(v)
def fd_target(fd):
    target = os.readlink(f"/proc/self/fd/{fd}")
    if target == "/dev/ptmx":
        with open(f"/proc/self/fdinfo/{fd}") as info:
            for line in info:
                if line.startswith("tty-index:"):
                    return f"{target}#tty-index={line.split(':', 1)[1].strip()}"
    return target
targets = {}
for fd in fds:
    try:
        targets[str(fd)] = fd_target(fd)
    except OSError:
        pass
with open(out_fds, "w") as fh:
    json.dump(targets, fh)
document["format"] = 99
with open(path, "w") as fh:
    json.dump(document, fh)
"#,
        )
        .unwrap();
        wrapper.push_str(&format!(
            "python3 {} \"$CHARIOX_HANDOVER\" {} {}\n",
            helper.display(),
            captured.display(),
            captured_fds.display(),
        ));
    }
    if corruption == Corruption::CodexPart {
        wrapper.push_str(
            "python3 - \"$CHARIOX_HANDOVER\" <<'PY'\nimport json, sys\npath = sys.argv[1]\n\
             document = json.load(open(path))\nfor part in document['providers']:\n    \
             if 'codex' in part['process']:\n        \
             part['process']['codex']['turn']['next_request_id'] = 'corrupt'\n\
             json.dump(document, open(path, 'w'))\nPY\n",
        );
    }
    if let Some(capture) = &capture {
        wrapper.push_str(&format!("cp \"$CHARIOX_HANDOVER\" {}\n", capture.display()));
    }
    wrapper.push_str(&format!("fi\nexec {} \"$@\"\n", real.display()));
    install(
        |staged| std::fs::write(staged, &wrapper).unwrap(),
        installed,
    );
}

struct Kernel {
    child: Child,
    scratch: PathBuf,
    port: u16,
    // None: the kernel writes its own laptop token, which admits terminals.
    token: Option<String>,
}

impl Drop for Kernel {
    fn drop(&mut self) {
        let pid = self.child.id() as i32;
        if pid > 1 && self.child.try_wait().unwrap().is_none() {
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(short_socket_path(self.port).parent().unwrap());
    }
}

fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn start_kernel(scratch: &Path) -> Kernel {
    start_kernel_with(scratch, &[])
}

fn start_kernel_with(scratch: &Path, env: &[(&str, PathBuf)]) -> Kernel {
    start_kernel_inheriting(scratch, env, &[])
}

/// Starts the kernel with `inherited` descriptors open in it (and only in it),
/// as a supervisor hands them over.
fn start_kernel_inheriting(scratch: &Path, env: &[(&str, PathBuf)], inherited: &[i32]) -> Kernel {
    launch_kernel(scratch, env, inherited, true)
}

/// Starts the kernel as on a laptop: clients connect with the token it writes,
/// as terminals, which may focus agents (as the browser does).
fn start_laptop_kernel(scratch: &Path, env: &[(&str, PathBuf)]) -> Kernel {
    launch_kernel(scratch, env, &[], false)
}

/// A Unix socket path holds at most 107 bytes, and a build host's temp directory can be long
/// (the farm's is): the kernel's socket lives in a short directory named by its port.
fn short_socket_path(port: u16) -> PathBuf {
    // The kernel owns its socket's directory (it sets it to 0700), so it is a directory of its own.
    PathBuf::from(format!("/tmp/hrk-{}-{port}/k.sock", std::process::id()))
}

fn launch_kernel(
    scratch: &Path,
    env: &[(&str, PathBuf)],
    inherited: &[i32],
    host_token: bool,
) -> Kernel {
    // The drill may point at another build, e.g. the base binary for the red run.
    let binary = std::env::var_os("CHARIOX_HOT_RELOAD_KERNEL")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_chariox-kernel")));
    std::fs::create_dir_all(scratch.join("project")).unwrap();
    std::fs::create_dir_all(scratch.join("bin")).unwrap();
    // Run an installed copy, so the upgrade can replace what its path names.
    let installed = scratch.join("bin/chariox-kernel");
    install(
        |staged| {
            std::fs::copy(&binary, staged).unwrap();
        },
        &installed,
    );
    let port = free_port();
    let token = format!("{:032x}", rand::random::<u128>());
    let log = std::fs::File::create(scratch.join("kernel.log")).unwrap();
    // A managed kernel reads its token from a file its supervisor wrote.
    let token_file = env
        .iter()
        .find(|(name, _)| *name == "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE");
    if let Some((_, path)) = token_file {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        std::io::Write::write_all(&mut file, token.as_bytes()).unwrap();
    }
    let files = PROGRAM_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let mut command = Command::new(&installed);
    command.env_clear();
    let inherited = inherited.to_vec();
    // SAFETY: fcntl is async-signal-safe; it runs in the child between fork and exec.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut command, move || {
            for fd in &inherited {
                if libc::fcntl(*fd, libc::F_SETFD, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    if token_file.is_none() && host_token {
        command.env("CHARIOX_KERNEL_LOCAL_AUTH_TOKEN", &token);
    }
    let child = command
        .env("HOME", scratch.join("home"))
        .env("PATH", "/usr/bin:/bin")
        .env("SHELL", "/bin/sh")
        // The release-gate drill runs on a copy of a live kernel's state, which binds the
        // absolute paths of its home: the drill mounts the copy at that path.
        .env(
            "CHARIOX_HOME",
            std::env::var_os("CHARIOX_HOT_RELOAD_HOME")
                .map_or_else(|| scratch.join("home/.chariox"), PathBuf::from),
        )
        .env("CHARIOX_LOG_DIR", scratch.join("logs"))
        .env("CHARIOX_KERNEL_HOST", "127.0.0.1")
        .env("CHARIOX_KERNEL_PORT", port.to_string())
        .env("CHARIOX_MCP_PORT", free_port().to_string())
        .env("CHARIOX_DAEMON_SOCKET", short_socket_path(port))
        .envs(env.iter().map(|(name, value)| (*name, value)))
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    drop(files);
    Kernel {
        child,
        scratch: scratch.to_path_buf(),
        port,
        token: host_token.then_some(token),
    }
}

async fn connect(kernel: &Kernel, within: Duration) -> Socket {
    let deadline = Instant::now() + within;
    loop {
        let mut request = format!("ws://127.0.0.1:{}/kernel", kernel.port)
            .into_client_request()
            .unwrap();
        let token = kernel.token.clone().or_else(|| laptop_token(kernel));
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", token.unwrap_or_default())
                .parse()
                .unwrap(),
        );
        if let Ok((socket, _)) = connect_async(request).await {
            return socket;
        }
        assert!(
            Instant::now() < deadline,
            "the kernel did not accept a connection"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The token a laptop kernel wrote for its terminals (a new one per program).
fn laptop_token(kernel: &Kernel) -> Option<String> {
    fn find(dir: &Path, name: &str) -> Option<PathBuf> {
        std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                find(&path, name)
            } else {
                (path.ends_with(Path::new("kernel-local-auth").join(name))).then_some(path)
            }
        })
    }
    let home = std::env::var_os("CHARIOX_HOT_RELOAD_HOME")
        .map_or_else(|| kernel.scratch.join("home"), PathBuf::from);
    let path = find(&home, &format!("{}.token", kernel.port))?;
    Some(std::fs::read_to_string(path).ok()?.trim().to_string())
}

async fn request<S>(socket: &mut WebSocketStream<S>, body: Value) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    request_result(socket, body).await.unwrap()
}

async fn request_result<S>(socket: &mut WebSocketStream<S>, body: Value) -> Result<Value, Value>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let id = format!("hot-reload-{:016x}", rand::random::<u64>());
    let frame = json!({"type": "request", "request_id": id, "command_id": id, "request": body});
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let frame: Value = serde_json::from_str(&text).unwrap();
                    if frame["type"] == "response" && frame["request_id"] == id.as_str() {
                        return if frame["error"].is_null() {
                            Ok(frame["response"].clone())
                        } else {
                            Err(frame["error"].clone())
                        };
                    }
                }
                Some(Ok(Message::Ping(data))) => socket.send(Message::Pong(data)).await.unwrap(),
                Some(Ok(_)) => {}
                other => panic!("the kernel connection ended: {other:?}"),
            }
        }
    })
    .await
    .expect("the kernel answered in time")
}

/// Where `/proc/<pid>/<name>` of the kernel points, or `None` when the
/// reading user may not see it: a kernel that holds a local token is
/// non-dumpable (`PR_SET_DUMPABLE 0`), so its `/proc` links belong to root and
/// an ordinary user, as in CI, is refused. Root still gets every check.
#[cfg(target_os = "linux")]
fn kernel_link(pid: u32, name: &str) -> Option<PathBuf> {
    match std::fs::read_link(format!("/proc/{pid}/{name}")) {
        Ok(target) => Some(target),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => None,
        Err(error) => panic!("cannot read /proc/{pid}/{name}: {error}"),
    }
}

#[cfg(target_os = "linux")]
fn assert_runs(pid: u32, installed: &Path) {
    if let Some(program) = kernel_link(pid, "exe") {
        assert_eq!(
            program, installed,
            "the kernel runs the newly installed program"
        );
    }
}

async fn closed_by_the_old_program(mut socket: Socket) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(Message::Ping(data))) => {
                    let _ = socket.send(Message::Pong(data)).await;
                }
                Some(Ok(_)) => {}
            }
        }
    })
    .await
    .expect("the old kernel program ended its connections");
}

async fn terminal(socket: &mut Socket, session_id: &str, operation: Value) -> Value {
    let response = request(
        socket,
        json!({"RoomTerminal": {"session_id": session_id, "operation": operation}}),
    )
    .await;
    response["RoomTerminal"]["result"].clone()
}

#[test]
fn a_hot_reload_keeps_a_running_terminal_command_and_its_output() {
    let scratch = TestTempDir::new("hr");
    let mut kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        // Prints before, during and after the swap: it waits after tick-9
        // until the new program runs, however long the swap takes.
        let go = scratch.join("go");
        let script = format!(
            "i=0; while [ $i -lt 80 ]; do echo tick-$i; i=$((i+1)); sleep 0.1; \
             if [ $i -eq 10 ]; then while [ ! -e {} ]; do sleep 0.1; done; fi; done; echo done",
            go.display()
        );
        let opened = terminal(
            &mut socket,
            &session_id,
            json!({"operation": "open", "cols": 80, "rows": 24,
                "command": ["/bin/sh", "-c", script]}),
        )
        .await;
        let terminal_id = opened["terminal"]["terminal_id"]
            .as_str()
            .unwrap()
            .to_string();
        let mut output = Vec::new();
        let mut offset = 0;
        while !String::from_utf8_lossy(&output).contains("tick-5") {
            let page = terminal(
                &mut socket,
                &session_id,
                json!({"operation": "read_output", "terminal_id": terminal_id,
                    "after_offset": offset, "wait_ms": 500}),
            )
            .await;
            output.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(page["output"]["data_base64"].as_str().unwrap())
                    .unwrap(),
            );
            offset = page["output"]["next_offset"].as_u64().unwrap();
        }

        // The upgrade installs the new program over the old one, then asks
        // the running kernel to reload.
        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        // The old program's connections end with it; a refused reload would
        // keep this one open.
        closed_by_the_old_program(socket).await;
        #[cfg(target_os = "linux")]
        assert_runs(pid as u32, &installed);
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        std::fs::write(&go, "").unwrap();

        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            let page = terminal(
                &mut socket,
                &session_id,
                json!({"operation": "read_output", "terminal_id": terminal_id,
                    "after_offset": offset, "wait_ms": 500}),
            )
            .await;
            assert_eq!(page["output"]["gap"], false, "{page}");
            output.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(page["output"]["data_base64"].as_str().unwrap())
                    .unwrap(),
            );
            offset = page["output"]["next_offset"].as_u64().unwrap();
            let status = page["output"]["terminal"]["status"].clone();
            if status["state"] == "ended" && page["output"]["data_base64"] == "" {
                break status;
            }
            assert!(Instant::now() < deadline, "the command did not finish");
        };
        assert_eq!(
            status["outcome"],
            json!({"reason": "program_exited", "exit_code": 0, "signal": null}),
            "{status}"
        );
        let text = String::from_utf8_lossy(&output);
        for tick in 0..80 {
            assert_eq!(
                text.matches(&format!("tick-{tick}\r\n")).count(),
                1,
                "line tick-{tick} is missing or repeated: {text}"
            );
        }
        assert!(text.contains("done"), "{text}");
    });
    assert!(
        kernel.child.try_wait().unwrap().is_none(),
        "the kernel process kept its PID through the reload"
    );
}

#[test]
fn a_reload_to_a_program_that_cannot_take_the_handover_changes_nothing() {
    a_refused_reload_changes_nothing("hr-refused", |scratch| {
        // An older program that knows no handover format.
        install(
            |staged| std::fs::write(staged, "#!/bin/sh\nexit 2\n").unwrap(),
            &scratch.join("bin/chariox-kernel"),
        );
    });
}

/// A handover that cannot be written is found while the kernel can still refuse the reload, not
/// after it stopped every terminal and turn for it.
#[test]
fn a_reload_whose_handover_cannot_be_written_changes_nothing() {
    a_refused_reload_changes_nothing("hr-unwritten", |scratch| {
        // A folder in the place of the file the kernel writes the handover to.
        let state = scratch.join("home/.chariox/state");
        assert!(state.is_dir(), "the kernel's state folder moved");
        std::fs::create_dir(state.join("handover.partial")).unwrap();
    });
}

fn a_refused_reload_changes_nothing(name: &str, spoil: impl FnOnce(&Path)) {
    let scratch = TestTempDir::new(name);
    let kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let opened = terminal(
            &mut socket,
            &session_id,
            json!({"operation": "open", "cols": 80, "rows": 24,
                "command": ["/bin/sh", "-c", "sleep 3; echo still-here"]}),
        )
        .await;
        let terminal_id = opened["terminal"]["terminal_id"].as_str().unwrap();
        spoil(&scratch);
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        // The kernel kept running and its connection open: the output arrives here.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let page = terminal(
                &mut socket,
                &session_id,
                json!({"operation": "read_output", "terminal_id": terminal_id,
                    "after_offset": 0, "wait_ms": 500}),
            )
            .await;
            let output = base64::engine::general_purpose::STANDARD
                .decode(page["output"]["data_base64"].as_str().unwrap())
                .unwrap();
            if String::from_utf8_lossy(&output).contains("still-here") {
                break;
            }
            assert!(Instant::now() < deadline, "{page}");
        }
    });
}

/// TerminalScope replaced session-only persisted terminal records. A predecessor
/// advertising their old format must be rejected before any PTY is handed over.
#[test]
fn a_reload_with_the_previous_terminal_record_format_keeps_scrollback_and_input() {
    fn refusal_count(scratch: &Path) -> usize {
        std::fs::read_dir(scratch.join("logs"))
            .unwrap()
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .map(|log| {
                log.matches("hot reload refused; the kernel keeps running")
                    .count()
            })
            .sum()
    }

    let scratch = TestTempDir::new("hr-terminal-format");
    let kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"].as_str().unwrap();
        let opened = terminal(
            &mut socket,
            session_id,
            json!({"operation": "open", "cols": 80, "rows": 24,
                "command": ["/bin/sh", "-c", "echo scrollback-before; read line; echo continued-$line"]}),
        )
        .await;
        let terminal_id = opened["terminal"]["terminal_id"].as_str().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let page = terminal(&mut socket, session_id,
                json!({"operation": "read_output", "terminal_id": terminal_id,
                    "after_offset": 0, "wait_ms": 500})).await;
            let output = base64::engine::general_purpose::STANDARD
                .decode(page["output"]["data_base64"].as_str().unwrap()).unwrap();
            if String::from_utf8_lossy(&output).contains("scrollback-before") { break; }
            assert!(Instant::now() < deadline, "{page}");
        }
        let installed = scratch.join("bin/chariox-kernel");
        // Both 13 on the owning branch and 14 on its reviewed union carried
        // incompatible terminal records; later union handovers also used 15.
        for format in [13, 14, 15] {
            let refused_before = refusal_count(&scratch);
            install(|staged| std::fs::write(staged,
                format!("#!/bin/sh\n[ \"$1\" = --handover-format ] && echo {format} && exit 0\nexit 2\n")).unwrap(), &installed);
            let pid = kernel.child.id() as i32;
            assert!(pid > 1);
            unsafe { libc::kill(pid, libc::SIGUSR2) };
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                if refusal_count(&scratch) > refused_before { break; }
                assert!(Instant::now() < deadline, "format {format} was not refused");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        let input = terminal(&mut socket, session_id,
            json!({"operation": "input", "terminal_id": terminal_id,
                "data_base64": base64::engine::general_purpose::STANDARD.encode("after\n")})).await;
        assert!(input.get("input").is_some(), "{input}");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let page = terminal(&mut socket, session_id,
                json!({"operation": "read_output", "terminal_id": terminal_id,
                    "after_offset": 0, "wait_ms": 500})).await;
            let output = base64::engine::general_purpose::STANDARD
                .decode(page["output"]["data_base64"].as_str().unwrap()).unwrap();
            let text = String::from_utf8_lossy(&output);
            if text.contains("continued-after") {
                assert!(text.contains("scrollback-before"), "{text}");
                assert_eq!(page["output"]["gap"], false, "{page}");
                break;
            }
            assert!(Instant::now() < deadline, "{page}");
        }
    });
}

/// A managed kernel reads its token from a file its supervisor wrote and
/// deleted it; the new program must still accept the same token.
#[test]
fn a_kernel_whose_token_came_from_a_file_keeps_it_across_a_hot_reload() {
    let scratch = TestTempDir::new("hr-token");
    let token_file = scratch.join("kernel.token");
    let kernel = start_kernel_with(
        &scratch,
        &[("CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE", token_file.clone())],
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let socket = connect(&kernel, Duration::from_secs(60)).await;
        assert!(!token_file.exists(), "the kernel consumes its token file");
        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        connect(&kernel, Duration::from_secs(60)).await;
    });
    assert!(!token_file.exists(), "no token is left on disk");
    #[cfg(target_os = "linux")]
    assert_runs(kernel.child.id(), &scratch.join("bin/chariox-kernel"));
}

// O3 (queue row 372): the kernel itself names the running kernel in its pid file.
#[test]
fn the_pid_file_names_the_running_kernel_after_start_and_after_a_hot_reload() {
    let scratch = TestTempDir::new("hr-pid");
    let mut kernel = start_kernel(&scratch);
    let pid_file = scratch
        .join("home/.chariox/state/kernel-pid")
        .join(format!("{}.pid", kernel.port));
    let pid = kernel.child.id();
    let named = |what: &str| {
        std::fs::read_to_string(&pid_file)
            .unwrap_or_else(|error| panic!("{what}: no pid file: {error}"))
            .trim()
            .to_string()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let socket = connect(&kernel, Duration::from_secs(60)).await;
        assert_eq!(named("after start"), pid.to_string());
        // A reload replaces the program in place; the new program writes it again.
        std::fs::remove_file(&pid_file).unwrap();
        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        unsafe { libc::kill(pid as i32, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        connect(&kernel, Duration::from_secs(60)).await;
        assert_eq!(named("after the hot reload"), pid.to_string());
        // A planned stop leaves no file naming a kernel that is gone.
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(30);
        while kernel.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the kernel stopped");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    assert!(!pid_file.exists(), "a stopped kernel leaves no pid file");
}

/// A client resumes its subscription on the attachment it had: a browser whose
/// attachment is gone waits for its Room to retry (seconds) before it shows the
/// output again.
#[test]
fn a_client_keeps_its_attachment_across_a_hot_reload() {
    let scratch = TestTempDir::new("hr-attach");
    let kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let attached = request(
            &mut socket,
            json!({"AttachToSession": {"session_id": session_id,
                "client_id": "hot-reload-test", "capability_level": "FullTerminal"}}),
        )
        .await;
        let attachment_id = attached["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{attached}"))
            .to_string();
        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        // `request` fails on an error answer such as `attachment_not_found`.
        let pumped = request(
            &mut socket,
            json!({"PumpTerminalOutput": {"session_id": session_id, "attachment_id": attachment_id}}),
        )
        .await;
        assert!(pumped["TerminalOutput"].is_object(), "{pumped}");
    });
}

/// A local browser picks a kernel only while its presence record says it is
/// on the relay, so the new program must say so as soon as it is back on the
/// relay, not at its next presence heartbeat (10 s later in the web drill).
#[test]
fn a_reloaded_kernel_publishes_that_it_is_back_on_the_relay() {
    let scratch = TestTempDir::new("hr-presence");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // A relay that accepts the kernel and reads what it sends.
    let relay = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let relay_url = format!("ws://{}", relay.local_addr().unwrap());
    runtime.spawn(async move {
        while let Ok((stream, _)) = relay.accept().await {
            tokio::spawn(async move {
                if let Ok(mut socket) = accept_as_relay(stream).await {
                    while let Some(Ok(Message::Text(text))) = socket.next().await {
                        if text.starts_with("{\"kind\":\"daemon_register\"") {
                            let _ = socket
                                .send(Message::Text(r#"{"kind":"daemon_registered"}"#.into()))
                                .await;
                        }
                    }
                }
            });
        }
    });
    let kernel = start_kernel_with(
        &scratch,
        &[
            ("CHARIOX_RELAY_URL", PathBuf::from(&relay_url)),
            ("CHARIOX_RELAY_TOKEN", PathBuf::from("hot-reload-presence")),
            ("CHARIOX_DAEMON_ID", PathBuf::from("hr-presence")),
        ],
    );
    let record_path = scratch.join("home/.chariox/kernels/active/hr-presence.json");
    let on_relay_since = |started_after_ms: u64, within: Duration| {
        let deadline = Instant::now() + within;
        loop {
            let record = std::fs::read(&record_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            if record.as_ref().is_some_and(|record| {
                record["relay_connected"] == true
                    && record["started_at_ms"].as_u64() > Some(started_after_ms)
            }) {
                return epoch_ms();
            }
            assert!(
                Instant::now() < deadline,
                "the presence record never said the kernel is on the relay: {record:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    on_relay_since(0, Duration::from_secs(60));
    let installed = scratch.join("bin/chariox-kernel");
    install(
        |staged| {
            std::fs::copy(&installed, staged).unwrap();
        },
        &installed,
    );
    let reload_at = epoch_ms();
    let pid = kernel.child.id() as i32;
    assert!(pid > 1);
    unsafe { libc::kill(pid, libc::SIGUSR2) };
    let published_at = on_relay_since(reload_at, Duration::from_secs(30));
    let registered_at = logged_after(&scratch, "relay register sent", reload_at);
    assert!(
        published_at <= registered_at + 2_000,
        "the new program was back on the relay {} ms after the reload, but its presence record said so only {} ms after the reload",
        registered_at - reload_at,
        published_at - reload_at
    );
}

/// The relay tells a kernel's browsers why it left. The old program's last
/// relay message marks a hot reload as a reload (they retry within the swap);
/// an ordinary stop stays unmarked (they back off as for an outage).
#[test]
fn a_hot_reload_tells_the_relay_it_is_a_reload() {
    let scratch = TestTempDir::new("hr-relay-close");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // A relay that records the text messages of each kernel connection.
    let relay = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let relay_url = format!("ws://{}", relay.local_addr().unwrap());
    let connections = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<Value>>::new()));
    let recorded = connections.clone();
    runtime.spawn(async move {
        while let Ok((stream, _)) = relay.accept().await {
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let Ok(mut socket) = accept_as_relay(stream).await else {
                    return;
                };
                let index = {
                    let mut connections = recorded.lock().unwrap();
                    connections.push(Vec::new());
                    connections.len() - 1
                };
                while let Some(Ok(message)) = socket.next().await {
                    if let Message::Text(text) = message {
                        if let Ok(value) = serde_json::from_str::<Value>(&text) {
                            if value["kind"] == "daemon_register" {
                                let _ = socket
                                    .send(Message::Text(r#"{"kind":"daemon_registered"}"#.into()))
                                    .await;
                            }
                            recorded.lock().unwrap()[index].push(value);
                        }
                    }
                }
            });
        }
    });
    let mut kernel = start_kernel_with(
        &scratch,
        &[
            ("CHARIOX_RELAY_URL", PathBuf::from(&relay_url)),
            ("CHARIOX_RELAY_TOKEN", PathBuf::from("hot-reload-close")),
            ("CHARIOX_DAEMON_ID", PathBuf::from("hr-relay-close")),
        ],
    );
    // The kernel also opens other relay connections; its registrations are the
    // ones that send `daemon_register`, in order.
    let registration = |nth: usize, within: Duration| {
        let deadline = Instant::now() + within;
        loop {
            let found = connections
                .lock()
                .unwrap()
                .iter()
                .filter(|messages| {
                    messages
                        .iter()
                        .any(|message| message["kind"] == "daemon_register")
                })
                .nth(nth)
                .cloned();
            if let Some(messages) = found {
                return messages;
            }
            assert!(
                Instant::now() < deadline,
                "registration {nth} never came: {} connections",
                connections.lock().unwrap().len()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let last_message = |nth: usize| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let last = registration(nth, Duration::ZERO)
                .last()
                .cloned()
                .unwrap_or(Value::Null);
            if last["kind"] == "close" || Instant::now() >= deadline {
                return last;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    registration(0, Duration::from_secs(60));
    let installed = scratch.join("bin/chariox-kernel");
    install(
        |staged| {
            std::fs::copy(&installed, staged).unwrap();
        },
        &installed,
    );
    let pid = kernel.child.id() as i32;
    assert!(pid > 1);
    unsafe { libc::kill(pid, libc::SIGUSR2) };
    registration(1, Duration::from_secs(30));
    let close = last_message(0);
    assert!(
        close["kind"] == "close" && close["kernel_reload"] == true,
        "the old program's last relay message did not mark the reload: {close}"
    );

    unsafe { libc::kill(pid, libc::SIGTERM) };
    let deadline = Instant::now() + Duration::from_secs(20);
    while kernel.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the kernel did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    let close = last_message(1);
    assert!(
        close["kind"] == "close" && close.get("kernel_reload").is_none(),
        "an ordinary stop must not be marked as a reload: {close}"
    );
}

/// A kernel can be stopped the moment it registers, before the relay has answered and while its
/// start is still under way. It still tells the relay why it leaves.
#[test]
fn a_stop_during_the_relay_registration_still_closes_the_connection() {
    let scratch = TestTempDir::new("hr-relay-stop");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let relay = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let relay_url = format!("ws://{}", relay.local_addr().unwrap());
    let (pid_tx, pid_rx) = tokio::sync::watch::channel(0);
    let (read_tx, read_rx) = std::sync::mpsc::channel();
    // A relay that stops the kernel as soon as it reads the registration, never answers it, and
    // reports what that connection said once it ends.
    runtime.spawn(async move {
        while let Ok((stream, _)) = relay.accept().await {
            let (mut pid_rx, read_tx) = (pid_rx.clone(), read_tx.clone());
            tokio::spawn(async move {
                let Ok(mut socket) = accept_as_relay(stream).await else {
                    return;
                };
                let mut read = Vec::<Value>::new();
                while let Some(Ok(message)) = socket.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let value: Value = serde_json::from_str(&text).unwrap();
                    if value["kind"] == "daemon_register" {
                        let pid = *pid_rx.wait_for(|pid| *pid > 1).await.unwrap();
                        unsafe { libc::kill(pid, libc::SIGTERM) };
                    }
                    read.push(value);
                }
                if read.iter().any(|value| value["kind"] == "daemon_register") {
                    let _ = read_tx.send(read);
                }
            });
        }
    });
    let mut kernel = start_kernel_with(
        &scratch,
        &[
            ("CHARIOX_RELAY_URL", PathBuf::from(&relay_url)),
            ("CHARIOX_RELAY_TOKEN", PathBuf::from("hot-reload-stop")),
            ("CHARIOX_DAEMON_ID", PathBuf::from("hr-relay-stop")),
        ],
    );
    pid_tx.send(kernel.child.id() as i32).unwrap();
    let read = read_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("the kernel registered and its connection ended");
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = kernel.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the kernel did not stop");
        std::thread::sleep(Duration::from_millis(50));
    };
    let kinds: Vec<_> = read.iter().map(|message| message["kind"].clone()).collect();
    let last = read.last().unwrap();
    assert!(
        last["kind"] == "close" && last.get("kernel_reload").is_none() && status.success(),
        "the stopped kernel's last relay message is not its Close ({status}): {kinds:?}"
    );
}

/// A managed kernel reaches its slice Docker broker over a connection its
/// supervisor handed it (`CHARIOX_SLICE_DOCKER_BROKER_FD`, with no socket path
/// to reconnect to): the new program keeps that connection.
#[test]
fn a_hot_reload_keeps_the_managed_slice_broker_connection() {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    let scratch = TestTempDir::new("hr-broker");
    let (kernel_end, mut broker) = std::os::unix::net::UnixStream::pair().unwrap();
    let fd = kernel_end.as_raw_fd();
    let kernel = start_kernel_inheriting(
        &scratch,
        &[("CHARIOX_SLICE_DOCKER_BROKER_FD", fd.to_string().into())],
        &[fd],
    );
    #[cfg(target_os = "linux")]
    let socket_name = std::fs::read_link(format!("/proc/self/fd/{fd}")).unwrap();
    // Only the kernel holds its end now: the broker reads EOF once it closes.
    drop(kernel_end);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let socket = connect(&kernel, Duration::from_secs(60)).await;
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        connect(&kernel, Duration::from_secs(60)).await;
    });
    // The new program holds the connection: no EOF, and requests still reach
    // the broker (it sends none by itself).
    broker.set_nonblocking(true).unwrap();
    let mut byte = [0; 1];
    match broker.read(&mut byte) {
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("the broker connection ended at the hot reload: {other:?}"),
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(held) = kernel_link(kernel.child.id(), &format!("fd/{fd}")) {
            assert_eq!(held, socket_name, "the new program holds the connection");
        }
    }
}

#[test]
fn work_that_is_not_handed_over_stops_as_for_a_restart() {
    let scratch = TestTempDir::new("hr-exec");
    let kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let pid_file = scratch.join("exec.pid");
    let exec_pid = runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        // A Room exec has no PTY to hand over.
        let script = format!("echo $$ > {}; exec sleep 120", pid_file.display());
        request(
            &mut socket,
            json!({"RunCommand": {
                "target": {"kind": "room_workspace", "session_id": session_id},
                "operation": {"operation": "exec_open", "command": ["/bin/sh", "-c", script]}
            }}),
        )
        .await;
        let deadline = Instant::now() + Duration::from_secs(20);
        let exec_pid = loop {
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "the exec did not start");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        connect(&kernel, Duration::from_secs(60)).await;
        exec_pid
    });
    // Not left running unmanaged: ended (and reaped) as on a planned restart.
    let deadline = Instant::now() + Duration::from_secs(20);
    // Signal 0 only checks that the process still exists; ended and reaped
    // it does not.
    assert!(exec_pid > 1);
    while unsafe { libc::kill(exec_pid, 0) } == 0 {
        assert!(
            Instant::now() < deadline,
            "the exec kept running after the hot reload"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(target_os = "linux")]
/// A Room terminal whose command ended and left a detached job running
/// (`setsid nohup job &`): the pid of the job, once the session lists it.
async fn terminal_that_left_a_job(socket: &mut Socket, session_id: &str, scratch: &Path) -> i32 {
    let job = format!(
        "echo $$ > {}; exec sleep 600",
        scratch.join("job.pid").display()
    );
    terminal_that_left_a_job_running(socket, session_id, scratch, &job).await
}

/// The same, for a job that runs the shell `job` (its pid in `job.pid`).
#[cfg(target_os = "linux")]
async fn terminal_that_left_a_job_running(
    socket: &mut Socket,
    session_id: &str,
    scratch: &Path,
    job: &str,
) -> i32 {
    let pid_file = scratch.join("job.pid");
    let job_file = scratch.join("job.sh");
    std::fs::write(&job_file, job).unwrap();
    // The command stays a moment, so its watch sees the job before it ends.
    let script = format!(
        "setsid nohup sh {} >/dev/null 2>&1 & sleep 1",
        job_file.display()
    );
    let opened = terminal(
        socket,
        session_id,
        json!({"operation": "open", "cols": 80, "rows": 24,
            "command": ["/bin/sh", "-c", script]}),
    )
    .await;
    let terminal_id = opened["terminal"]["terminal_id"]
        .as_str()
        .unwrap()
        .to_string();
    // The terminal ends after its owner released the job.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let output = terminal(
            socket,
            session_id,
            json!({"operation": "read_output", "terminal_id": terminal_id,
                "after_offset": 0, "wait_ms": 0}),
        )
        .await;
        if output["output"]["terminal"]["status"]["state"] == "ended" {
            break;
        }
        assert!(Instant::now() < deadline, "the terminal never ended");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let pid = std::fs::read_to_string(&pid_file)
        .expect("the job started")
        .trim()
        .parse::<i32>()
        .unwrap();
    assert!(
        listed_job(socket, session_id, pid).await.is_some(),
        "the session does not list the job its terminal left"
    );
    pid
}

#[cfg(target_os = "linux")]
/// The session's process row for `pid`, as Health lists it.
async fn listed_job(socket: &mut Socket, session_id: &str, pid: i32) -> Option<Value> {
    let state = request(
        socket,
        json!({"GetMachineRoomResources": {"session_id": session_id}}),
    )
    .await;
    state["MachineRoomResources"]["processes"]
        .as_array()?
        .iter()
        .find(|row| row["pid"] == pid)
        .cloned()
}

#[cfg(target_os = "linux")]
/// The cgroup v2 path a process runs in, if the host has one.
fn memory_domain(pid: i32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("0::").map(str::to_string))
}

#[cfg(target_os = "linux")]
fn is_process_domain(path: &str, kernel_pid: u32) -> bool {
    // A lane may inherit its executor's process-* domain without delegation.
    // Only domains created by this test kernel establish a takeover obligation.
    let path = Path::new(path);
    path.file_name()
        .is_some_and(|leaf| leaf.to_string_lossy().starts_with("process-"))
        && path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|budget| {
                budget
                    .to_string_lossy()
                    .starts_with(&format!("chariox-{kernel_pid}-"))
            })
}

#[cfg(target_os = "linux")]
/// Field 22 of `/proc/<pid>/stat`: with the pid it names one process for good.
fn start_tick(pid: i32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_name = stat.rsplit_once(')')?.1;
    after_name.split_whitespace().nth(19).map(str::to_string)
}

#[cfg(target_os = "linux")]
async fn session_in(socket: &mut Socket, scratch: &Path) -> String {
    let project = scratch.join("project").display().to_string();
    let created = request(
        socket,
        json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
            "alias": null, "slice_ref": null, "no_subscribe": true}}),
    )
    .await;
    created["SessionCreated"]["session"]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[cfg(target_os = "linux")]
#[test]
fn a_hot_reload_keeps_a_job_an_exited_terminal_left_running_and_it_stays_controllable() {
    let scratch = TestTempDir::new("hr-released");
    let kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (pid, tick) = runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let session_id = session_in(&mut socket, &scratch).await;
        let pid = terminal_that_left_a_job(&mut socket, &session_id, &scratch).await;
        let listed = listed_job(&mut socket, &session_id, pid).await.unwrap();
        assert_eq!(listed["owner"]["kind"], "terminal", "{listed}");
        let tick = start_tick(pid).expect("the job runs");
        let before = listed["process_id"].as_str().unwrap().to_string();
        let domain = memory_domain(pid);

        let kernel_pid = kernel.child.id() as i32;
        assert!(kernel_pid > 1);
        unsafe { libc::kill(kernel_pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;

        assert_eq!(
            start_tick(pid).as_deref(),
            Some(tick.as_str()),
            "the reload ended the job or replaced its process"
        );
        let after = listed_job(&mut socket, &session_id, pid)
            .await
            .expect("the reloaded kernel lists the job again");
        assert_eq!(after["process_id"], before.as_str(), "{after}");
        assert_eq!(after["owner"], listed["owner"], "{after}");
        // Where the kernel can create memory domains, the new program holds
        // the job in a domain of its own budget.
        let moved = memory_domain(pid);
        if domain.as_deref().is_some_and(|path| is_process_domain(path, kernel.child.id())) {
            assert!(
                moved.as_deref().is_some_and(|path| is_process_domain(path, kernel.child.id())) && moved != domain,
                "the job was not moved into the new program's memory domain: {domain:?} -> {moved:?}"
            );
        }
        let stopped = request(
            &mut socket,
            json!({"StopSessionProcesses": {"session_id": session_id,
                "target": {"kind": "process", "process_id": before}}}),
        )
        .await;
        assert_eq!(
            stopped["SessionProcessesStopped"]["result"]["outcome"], "outside_end",
            "{stopped}"
        );
        (pid, tick)
    });
    // Stopped through the product after the reload: ended, not left behind.
    let deadline = Instant::now() + Duration::from_secs(20);
    while start_tick(pid).as_deref() == Some(tick.as_str()) {
        assert!(
            Instant::now() < deadline,
            "the stop after the reload did not end the job"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A released job that forks a long-lived child and ends right after a watch
/// sample: the child alone survives, in the memory domain, and the last sample
/// never listed it.
#[cfg(target_os = "linux")]
#[test]
fn a_hot_reload_keeps_the_child_a_released_job_forked_just_before_it_ended() {
    let scratch = TestTempDir::new("hr-forked");
    let kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let forked = runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let session_id = session_in(&mut socket, &scratch).await;
        // The job waits for the go signal, then forks the child and ends.
        let go = scratch.join("go");
        let child_file = scratch.join("child.pid");
        let job = format!(
            "echo $$ > {job}; read signal < {go}; \
             setsid sh -c 'echo $$ > {child}; exec sleep 600' >/dev/null 2>&1 & exit",
            job = scratch.join("job.pid").display(),
            go = go.display(),
            child = child_file.display(),
        );
        assert!(std::process::Command::new("mkfifo")
            .arg(&go)
            .status()
            .unwrap()
            .success());
        let pid = terminal_that_left_a_job_running(&mut socket, &session_id, &scratch, &job).await;
        let listed = listed_job(&mut socket, &session_id, pid).await.unwrap();
        // Without a kernel-created process cgroup (no writable cgroup v2
        // delegation) only sampled processes are known, so a child forked
        // between two samples cannot be recovered. The job has not forked
        // yet: stop it and leave nothing behind.
        if !memory_domain(pid)
            .as_deref()
            .is_some_and(|path| is_process_domain(path, kernel.child.id()))
        {
            eprintln!("skipped: the job has no kernel-created process cgroup on this host");
            let stopped = request(
                &mut socket,
                json!({"StopSessionProcesses": {"session_id": session_id,
                    "target": {"kind": "process", "process_id": listed["process_id"]}}}),
            )
            .await;
            assert_eq!(
                stopped["SessionProcessesStopped"]["result"]["outcome"], "outside_end",
                "{stopped}"
            );
            return None;
        }
        let sampled = listed["sampled_at_ms"].as_u64().unwrap();
        // Release the job right after a watch sample, so the next one is
        // 250 ms away and the reload comes first.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let row = listed_job(&mut socket, &session_id, pid).await.unwrap();
            if row["sampled_at_ms"].as_u64().unwrap() != sampled {
                break;
            }
            assert!(Instant::now() < deadline, "the watch never sampled again");
        }
        std::fs::write(&go, "go\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let child = loop {
            if let Some(child) = std::fs::read_to_string(&child_file)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok())
            {
                break child;
            }
            assert!(Instant::now() < deadline, "the job never forked its child");
            tokio::time::sleep(Duration::from_millis(1)).await;
        };
        let kernel_pid = kernel.child.id() as i32;
        assert!(kernel_pid > 1);
        unsafe { libc::kill(kernel_pid, libc::SIGUSR2) };
        let tick = start_tick(child).expect("the child runs");
        closed_by_the_old_program(socket).await;
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;

        assert_eq!(
            start_tick(child).as_deref(),
            Some(tick.as_str()),
            "the reload ended the job's child or replaced its process"
        );
        let after = listed_job(&mut socket, &session_id, child).await;
        let after = after.expect("the reloaded kernel lists the child again");
        assert_eq!(after["owner"]["kind"], "terminal", "{after}");
        let stopped = request(
            &mut socket,
            json!({"StopSessionProcesses": {"session_id": session_id,
                "target": {"kind": "process", "process_id": after["process_id"]}}}),
        )
        .await;
        assert_eq!(
            stopped["SessionProcessesStopped"]["result"]["outcome"], "outside_end",
            "{stopped}"
        );
        Some((child, tick))
    });
    let Some((child, tick)) = forked else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while start_tick(child).as_deref() == Some(tick.as_str()) {
        assert!(
            Instant::now() < deadline,
            "the stop after the reload did not end the child"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_real_shutdown_still_stops_the_jobs_an_exited_terminal_left_running() {
    let scratch = TestTempDir::new("hr-shutdown");
    let mut kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (pid, tick) = runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let session_id = session_in(&mut socket, &scratch).await;
        let pid = terminal_that_left_a_job(&mut socket, &session_id, &scratch).await;
        (pid, start_tick(pid).expect("the job runs"))
    });
    let kernel_pid = kernel.child.id() as i32;
    assert!(kernel_pid > 1);
    unsafe { libc::kill(kernel_pid, libc::SIGTERM) };
    let deadline = Instant::now() + Duration::from_secs(30);
    while kernel.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the kernel did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while start_tick(pid).as_deref() == Some(tick.as_str()) {
        assert!(
            Instant::now() < deadline,
            "the job outlived the kernel's shutdown"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_hot_reload_that_cannot_hand_over_stops_the_jobs_like_a_restart() {
    let scratch = TestTempDir::new("hr-nohandover");
    let mut kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (pid, tick) = runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let session_id = session_in(&mut socket, &scratch).await;
        let pid = terminal_that_left_a_job(&mut socket, &session_id, &scratch).await;
        let tick = start_tick(pid).expect("the job runs");
        // The kernel's trial of the handover file succeeds, and only then a folder takes the
        // place the handover itself is written to.
        let partial = scratch.join("home/.chariox/state/handover.partial");
        let blocked = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !partial.exists() {
                assert!(
                    Instant::now() < deadline,
                    "the kernel tried the handover file"
                );
            }
            while std::fs::create_dir(&partial).is_err() {
                assert!(Instant::now() < deadline, "the kernel finished its trial");
            }
        });
        let kernel_pid = kernel.child.id() as i32;
        assert!(kernel_pid > 1);
        unsafe { libc::kill(kernel_pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        blocked.join().unwrap();
        (pid, tick)
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    let exit = loop {
        if let Some(exit) = kernel.child.try_wait().unwrap() {
            break exit;
        }
        assert!(Instant::now() < deadline, "the kernel did not exit");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(!exit.success(), "the kernel exits as failed: {exit}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while start_tick(pid).as_deref() == Some(tick.as_str()) {
        assert!(
            Instant::now() < deadline,
            "the job outlived a reload that could not hand over"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_terminal_takes_input_after_a_hot_reload() {
    let scratch = TestTempDir::new("hr-input");
    let kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let opened = terminal(
            &mut socket,
            &session_id,
            json!({"operation": "open", "cols": 80, "rows": 24, "command": ["/bin/sh"]}),
        )
        .await;
        let terminal_id = opened["terminal"]["terminal_id"]
            .as_str()
            .unwrap()
            .to_string();
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let before = terminal(
            &mut socket,
            &session_id,
            json!({"operation": "read_output", "terminal_id": terminal_id,
                "after_offset": 0, "wait_ms": 0}),
        )
        .await["output"]["terminal"]["output_offset"]
            .as_u64()
            .unwrap();
        let typed = terminal(
            &mut socket,
            &session_id,
            json!({"operation": "input", "terminal_id": terminal_id,
                "data_base64": base64::engine::general_purpose::STANDARD
                    .encode("echo typed-$((40+2))\n")}),
        )
        .await;
        assert_eq!(typed["input"]["accepted"], true, "{typed}");
        // Only the shell's own answer prints 42; the echoed keys do not.
        let waited = terminal(
            &mut socket,
            &session_id,
            json!({"operation": "wait", "terminal_id": terminal_id,
                "watches": [{"kind": "output_contains", "text": "typed-42"}],
                "after_offset": before, "timeout_ms": 20000}),
        )
        .await;
        assert_eq!(
            waited["waited"]["fired"]["kind"], "output_matched",
            "{waited}"
        );
    });
}

/// Memory domains are cgroups, which only Linux has.
#[cfg(target_os = "linux")]
#[test]
fn an_adopted_terminal_keeps_its_memory_domain() {
    let scratch = TestTempDir::new("hr-domain");
    let kernel = start_kernel(&scratch);
    let joined = scratch.join("cgroup");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let domain = runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let script = format!("cat /proc/self/cgroup > {}; sleep 3", joined.display());
        terminal(
            &mut socket,
            &session_id,
            json!({"operation": "open", "cols": 80, "rows": 24,
                "command": ["/bin/sh", "-c", script]}),
        )
        .await;
        let deadline = Instant::now() + Duration::from_secs(20);
        let domain = loop {
            if let Some(path) = std::fs::read_to_string(&joined).ok().and_then(|text| {
                text.lines()
                    .find_map(|l| l.strip_prefix("0::"))
                    .map(str::to_string)
            }) {
                break Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/'));
            }
            assert!(Instant::now() < deadline, "the command did not start");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        connect(&kernel, Duration::from_secs(60)).await;
        domain
    });
    // Only where the kernel can create memory domains (cgroup v2 delegation).
    if !is_process_domain(&domain.to_string_lossy(), kernel.child.id()) {
        return;
    }
    // The new program owns the domain again: it ends with the process.
    let deadline = Instant::now() + Duration::from_secs(20);
    while domain.exists() {
        assert!(
            Instant::now() < deadline,
            "the adopted process's memory domain was left behind: {}",
            domain.display()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn connections_during_a_hot_reload_are_not_refused() {
    let scratch = TestTempDir::new("hr-listen");
    let kernel = start_kernel(&scratch);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let socket = connect(&kernel, Duration::from_secs(60)).await;
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        // Connect without pause through the swap (it takes well under 4 s).
        let swap = tokio::spawn(closed_by_the_old_program(socket));
        let mut refused = 0;
        let mut attempts = 0;
        let until = Instant::now() + Duration::from_secs(4);
        while Instant::now() < until {
            attempts += 1;
            if let Err(error) = TcpStream::connect(("127.0.0.1", kernel.port)).await {
                assert_eq!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionRefused,
                    "{error}"
                );
                refused += 1;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        swap.await.unwrap();
        connect(&kernel, Duration::from_secs(60)).await;
        assert_eq!(
            refused, 0,
            "{refused} of {attempts} connections were refused"
        );
    });
}

/// Claude Code as the kernel drives it (stream-json on stdin/stdout): each
/// prompt is a turn that streams 400 parts over 4 s, waiting halfway until
/// the test has upgraded the kernel. It records every start
/// and every prompt it receives.
const FAKE_CLAUDE: &str = r#"#!/bin/bash
if [[ "$1" == "--version" ]]; then printf 'Claude Code 2.1.207\n'; exit 0; fi
if [[ "$1" == "auth" && "$2" == "status" ]]; then
    printf '%s\n' '{"loggedIn":true,"authMethod":"claude.ai","email":"fixture@example.test","subscriptionType":"pro"}'
    exit 0
fi
if [[ " $* " == *" --output-format json "* ]]; then
    printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"num_turns":1,"result":"OK","usage":{"output_tokens":3}}'
    exit 0
fi
[[ " $* " == *" stream-json "* ]] || exit 0
# The kernel's model discovery runs Claude Code as a bare print run; only the turn's own process counts.
[[ " $* " == *" --no-session-persistence "* ]] && exit 0
record="$CHARIOX_FAKE_CLAUDE_RECORD"
session_mode=default
[[ " $* " == *" --session-id "* ]] && session_mode=new
[[ " $* " == *" --resume "* ]] && session_mode=resume
echo "start $$ parent=$PPID at=$EPOCHREALTIME run=${CHARIOX_PROVIDER_RUN_ID:-unbound} session=$session_mode token=${CLAUDE_CODE_OAUTH_TOKEN:+set}" >> "$record/starts"
# The tool servers the kernel names, with the token this process calls them with.
prev=""
for arg in "$@"; do [[ "$prev" == "--mcp-config" ]] && cp "$arg" "$record/mcp.json" 2>/dev/null; prev="$arg"; done
session=11111111-2222-4333-8444-555555555555
turn=0
# A process that has not read its input yet: a prompt larger than the pipe holds keeps the kernel's write busy.
if [[ -e "$record/stuck" ]]; then while [[ ! -e "$record/unstick" ]]; do sleep 0.1; done; fi
while IFS= read -r line; do
    [[ "$line" == *'"type":"user"'* ]] || continue
    turn=$((turn + 1))
    uuid=$(printf '%s' "$line" | sed -n 's/.*"uuid":"\([^"]*\)".*/\1/p')
    echo "prompt $turn" >> "$record/prompts"
    printf '%s\n' "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"$session\",\"model\":\"claude-haiku-5-5\"}"
    if [[ -e "$record/steer-tool" ]]; then
        printf '%s\n' '{"type":"assistant","message":{"id":"tool-invocation","role":"assistant","content":[{"type":"tool_use","id":"original-run","name":"mcp__chariox__chariox_agents_run","input":{"workers":[{"name":"worker","brief":"report WORKER-DONE"}]}}]}}'
        while IFS= read -r steering; do [[ "$steering" == *STEER-MARKER* ]] && break; done
        steer_uuid=$(printf '%s' "$steering" | sed -n 's/.*"uuid":"\([^"]*\)".*/\1/p')
        printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"original-run","content":[{"type":"text","text":"{\"workers\":[{\"name\":\"worker\",\"answer\":\"WORKER-DONE\"}]}"}]}]}}'
        printf '%s\n' '{"type":"assistant","message":{"id":"final-answer","role":"assistant","content":[{"type":"text","text":"WORKER-DONE and STEER-MARKER received"}]}}'
        printf '%s\n' "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"$session\",\"result\":\"done\",\"user_message_uuids\":[\"$uuid\",\"$steer_uuid\"]}"
        continue
    fi
    # One message whose text block streams as deltas, as with --include-partial-messages.
    printf '%s\n' "{\"type\":\"stream_event\",\"session_id\":\"$session\",\"event\":{\"type\":\"message_start\",\"message\":{\"id\":\"msg-$turn\",\"role\":\"assistant\",\"model\":\"claude-haiku-5-5\"}}}"
    printf '%s\n' "{\"type\":\"stream_event\",\"session_id\":\"$session\",\"event\":{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}}"
    text=""
    # A first turn that detaches a job and ends the process (a restart follows).
    parts=400
    if [[ -e "$record/detach" && ! -e "$record/detached" ]]; then
        touch "$record/detached"
        parts=1
        setsid nohup sh -c "echo \$\$ > $record/job.pid; exec sleep 600" >/dev/null 2>&1 &
        sleep 1
    fi
    for part in $(seq 1 $parts); do
        printf '%s\n' "{\"type\":\"stream_event\",\"session_id\":\"$session\",\"event\":{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"turn-$turn-part-$part \"}}}"
        text="${text}turn-$turn-part-$part "
        echo "part $part $EPOCHREALTIME" >> "$record/parts"
        # Halfway, wait for the upgrade: the turn is running when it happens.
        if [[ $part == 200 ]]; then
            for _ in $(seq 1 600); do [[ -e "$record/go" ]] && break; sleep 0.1; done
        fi
        sleep 0.01
    done
    printf '%s\n' "{\"type\":\"stream_event\",\"session_id\":\"$session\",\"event\":{\"type\":\"content_block_stop\",\"index\":0}}"
    printf '%s\n' "{\"type\":\"assistant\",\"session_id\":\"$session\",\"message\":{\"id\":\"msg-$turn\",\"role\":\"assistant\",\"model\":\"claude-haiku-5-5\",\"content\":[{\"type\":\"text\",\"text\":\"$text\"}]}}"
    printf '%s\n' "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"$session\",\"result\":\"turn-$turn-done\",\"user_message_uuids\":[\"$uuid\"]}"
    echo "result $turn" >> "$record/parts"
    [[ $parts == 1 ]] && exit 0
done
"#;

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn a_hot_reload_keeps_a_running_claude_turn() {
    claude_turn_across_a_hot_reload(Login::Native);
}

/// The new program's Vault may be locked or, here, empty: the turn keeps the
/// login it runs with.
#[test]
fn a_hot_reload_keeps_a_claude_turn_whose_login_is_in_the_vault() {
    claude_turn_across_a_hot_reload(Login::Vault);
}

/// Launch credentials larger than a pipe holds still reach the next program.
#[test]
fn a_hot_reload_keeps_a_claude_turn_with_launch_credentials_larger_than_a_pipe() {
    claude_turn_across_a_hot_reload(Login::LargeVault);
}

#[derive(Debug, PartialEq)]
enum Login {
    Native,
    Vault,
    LargeVault,
}

impl Login {
    fn vault_token(&self) -> Option<String> {
        match self {
            Login::Native => None,
            Login::Vault => Some("fixture-token".into()),
            // More than a pipe holds (64 KiB), less than one exec string (128 KiB).
            Login::LargeVault => Some("t".repeat(100 << 10)),
        }
    }
}

/// The Claude process calls the kernel's tools with the token its tool config named, a runtime
/// tool and a Vault tool: they answer before the reload and after it, whether or not a
/// recovered prompt has claimed the run yet.
async fn run_calls_its_tools(record: &Path, when: &str) {
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(record.join("mcp.json")).unwrap()).unwrap();
    let (url, authorization) = config["mcpServers"]
        .as_object()
        .unwrap()
        .values()
        .find_map(|server| {
            Some((
                server["url"].as_str()?.to_string(),
                server["headers"]["Authorization"].as_str()?.to_string(),
            ))
        })
        .expect("the run's tool config names the kernel's tool server");
    for (id, tool) in [
        (1, "chariox_list_extensions"),
        (2, "chariox_list_credential_handles"),
    ] {
        let (url, authorization) = (url.clone(), authorization.clone());
        let body = tokio::task::spawn_blocking(move || {
            let answer = ureq::post(&url)
                .set("Authorization", &authorization)
                .set("Content-Type", "application/json")
                .set("Accept", "application/json, text/event-stream")
                .send_string(
                    &json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                        "params": {"name": tool, "arguments": {}}})
                    .to_string(),
                );
            match answer {
                Ok(response) | Err(ureq::Error::Status(_, response)) => {
                    response.into_string().unwrap_or_default()
                }
                Err(error) => error.to_string(),
            }
        })
        .await
        .unwrap();
        for refused in [
            "invalid runtime MCP auth token",
            "Vault operations require one authenticated provider run",
        ] {
            assert!(
                !body.contains(refused),
                "{tool} {when}: the surviving run's token was refused: {body}"
            );
        }
        assert!(body.contains("\"result\""), "{tool} {when}: {body}");
    }
}

fn claude_turn_across_a_hot_reload(login: Login) {
    let scratch = TestTempDir::new("hr-claude");
    let record = scratch.join("record");
    std::fs::create_dir_all(&record).unwrap();
    let claude = scratch.join("claude");
    std::fs::write(&claude, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(scratch.join("claude-config")).unwrap();
    let mut env = vec![
        ("CHARIOX_CLAUDE_BIN", claude.clone()),
        ("CHARIOX_FAKE_CLAUDE_RECORD", record.clone()),
        ("CLAUDE_CONFIG_DIR", scratch.join("claude-config")),
        ("XDG_CONFIG_HOME", scratch.join("config")),
        ("XDG_STATE_HOME", scratch.join("state")),
        ("XDG_CACHE_HOME", scratch.join("cache")),
    ];
    match login {
        // A signed-in default account, as the kernel checks it before a launch.
        Login::Native => std::fs::write(
            scratch.join("claude-config/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"fixture","refreshToken":"fixture"}}"#,
        )
        .unwrap(),
        // A Vault that lives in the kernel's memory only.
        _ => {
            std::fs::create_dir_all(scratch.join("home/.chariox")).unwrap();
            std::fs::write(
                scratch.join("home/.chariox/config.toml"),
                "[credential_vault]\nbackend = \"process_memory\"\n",
            )
            .unwrap();
            env.push(("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1".into()));
        }
    }
    let kernel = start_kernel_with(&scratch, &env);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        if let Some(token) = login.vault_token() {
            request(
                &mut socket,
                json!({"SetProviderAccountCredential": {"provider": "claude",
                    "account_profile": "default", "value": token,
                    "run": false, "overwrite": true}}),
            )
            .await;
        }
        let spawned = request(
            &mut socket,
            json!({"SpawnAgent": {"session_id": session_id, "alias": "writer",
                "provider": "claude", "model": "claude-haiku-5-5", "effort": null,
                "worktree_id": null, "no_subscribe": true}}),
        )
        .await;
        let agent_id = spawned["AgentSpawned"]["agent"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_string();
        let attached = request(
            &mut socket,
            json!({"AttachToSession": {"session_id": session_id,
                "client_id": "hot-reload-test", "capability_level": "FullTerminal"}}),
        )
        .await;
        let attachment_id = attached["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{attached}"))
            .to_string();
        request(
            &mut socket,
            json!({"SubmitPrompt": {"session_id": session_id, "attachment_id": attachment_id,
                "target_agent_id": agent_id, "prompt": "write sixteen parts", "attachments": []}}),
        )
        .await;

        // Upgrade while the turn streams.
        let deadline = Instant::now() + Duration::from_secs(60);
        while lines(&record.join("parts")).len() < 40 {
            assert!(
                Instant::now() < deadline,
                "the turn did not start streaming"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        run_calls_its_tools(&record, "before the reload").await;
        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;

        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        run_calls_its_tools(&record, "after the reload").await;
        std::fs::write(record.join("go"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let state = request(
                &mut socket,
                json!({"GetSessionState": {"session_id": session_id}}),
            )
            .await;
            let settled = state["SessionState"]["session"]["prompt_states"][&agent_id]
                ["active_prompt"]
                .is_null();
            if settled
                && lines(&record.join("parts")).last().map(String::as_str) == Some("result 1")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the turn did not complete: {state}"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let history = request(
            &mut socket,
            json!({"GetSessionHistoryOutline": {"session_id": session_id,
                "agent_ids": [agent_id], "include_prefetched_content": true}}),
        )
        .await
        .to_string();
        std::fs::write(scratch.join("history.json"), &history).unwrap();
        // Every part once: none lost or repeated across the swap.
        for part in 1..=400 {
            assert_eq!(
                history.matches(&format!("turn-1-part-{part} ")).count(),
                1,
                "part {part} is not in history once: {history}"
            );
        }
        assert!(!history.contains("interrupted"), "{history}");
    });
    // One process ran the whole turn, and it got the prompt once.
    assert_eq!(
        lines(&record.join("starts")).len(),
        1,
        "Claude Code was restarted"
    );
    assert_eq!(lines(&record.join("prompts")), ["prompt 1"]);
    if login.vault_token().is_some() {
        assert!(lines(&record.join("starts"))[0].ends_with("token=set"));
    }
    #[cfg(target_os = "linux")]
    assert_runs(kernel.child.id(), &scratch.join("bin/chariox-kernel"));
}

fn claude_launch_receipts(scratch: &Path) -> std::io::Result<Vec<Value>> {
    use std::io::BufRead as _;
    let mut receipts = Vec::new();
    let mut invalid_lines = 0;
    'files: for entry in std::fs::read_dir(scratch.join("logs"))? {
        let path = entry?.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "ndjson")
        {
            continue;
        }
        for line in std::io::BufReader::new(std::fs::File::open(path)?).lines() {
            let Ok(record) = serde_json::from_str::<Value>(&line?) else {
                invalid_lines += 1;
                continue;
            };
            if !matches!(
                record["component"].as_str(),
                Some(
                    "daemon.provider.claude_process"
                        | "daemon.provider_process_gc"
                        | "hot_reload.claude"
                )
            ) {
                continue;
            }
            // Retain lifecycle identifiers, never argv, credentials or unrelated log fields.
            let mut receipt = serde_json::Map::new();
            for key in [
                "timestamp_ms",
                "component",
                "message",
                "pid",
                "claude_pid",
                "provider_run_id",
                "operation",
                "error_kind",
                "os_error",
            ] {
                if let Some(value) = record.get(key) {
                    receipt.insert(key.into(), value.clone());
                }
            }
            receipts.push(Value::Object(receipt));
            if receipts.len() == 64 {
                eprintln!("Claude lifecycle diagnostics reached the 64-record bound; receipts may be incomplete");
                break 'files;
            }
        }
    }
    if invalid_lines != 0 {
        eprintln!("Claude lifecycle diagnostics could not parse {invalid_lines} log lines; receipts may be incomplete");
    }
    receipts.sort_by_key(|receipt| receipt["timestamp_ms"].as_u64());
    Ok(receipts)
}

/// The reviewer's case: an agent's earlier Claude process ended leaving a
/// detached build, and the agent's current turn is handed over.
#[cfg(target_os = "linux")]
#[test]
fn a_hot_reload_keeps_a_job_an_ended_claude_process_left_and_it_stays_controllable() {
    let scratch = TestTempDir::new("hr-agentjob");
    let record = scratch.join("record");
    std::fs::create_dir_all(&record).unwrap();
    std::fs::write(record.join("detach"), "").unwrap();
    let claude = scratch.join("claude");
    std::fs::write(&claude, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(scratch.join("claude-config")).unwrap();
    std::fs::write(
        scratch.join("claude-config/.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture","refreshToken":"fixture"}}"#,
    )
    .unwrap();
    let env = vec![
        ("CHARIOX_CLAUDE_BIN", claude.clone()),
        ("CHARIOX_FAKE_CLAUDE_RECORD", record.clone()),
        ("CLAUDE_CONFIG_DIR", scratch.join("claude-config")),
        ("XDG_CONFIG_HOME", scratch.join("config")),
        ("XDG_STATE_HOME", scratch.join("state")),
        ("XDG_CACHE_HOME", scratch.join("cache")),
    ];
    let kernel = start_kernel_with(&scratch, &env);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (pid, tick) = runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let session_id = session_in(&mut socket, &scratch).await;
        let spawned = request(
            &mut socket,
            json!({"SpawnAgent": {"session_id": session_id, "alias": "builder",
                "provider": "claude", "model": "claude-haiku-5-5", "effort": null,
                "worktree_id": null, "no_subscribe": true}}),
        )
        .await;
        let agent_id = spawned["AgentSpawned"]["agent"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_string();
        let attached = request(
            &mut socket,
            json!({"AttachToSession": {"session_id": session_id,
                "client_id": "hot-reload-test", "capability_level": "FullTerminal"}}),
        )
        .await;
        let attachment_id = attached["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{attached}"))
            .to_string();
        let submit = |prompt: &'static str| {
            json!({"SubmitPrompt": {"session_id": session_id, "attachment_id": attachment_id,
                "target_agent_id": agent_id, "prompt": prompt, "attachments": []}})
        };
        // Turn 1 detaches the job and its process ends.
        request(&mut socket, submit("start the build")).await;
        let deadline = Instant::now() + Duration::from_secs(60);
        while lines(&record.join("parts")).last().map(String::as_str) != Some("result 1") {
            assert!(Instant::now() < deadline, "the first turn did not end");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let starts_after_first_result = lines(&record.join("starts"));
        let pid = std::fs::read_to_string(record.join("job.pid"))
            .expect("the job started")
            .trim()
            .parse::<i32>()
            .unwrap();
        // Turn 2 runs in a new process, streaming when the kernel is upgraded.
        request(&mut socket, submit("write sixteen parts")).await;
        let deadline = Instant::now() + Duration::from_secs(60);
        while lines(&record.join("parts")).len() < 40 {
            assert!(Instant::now() < deadline, "the second turn did not stream");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let listed = {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(listed) = listed_job(&mut socket, &session_id, pid).await {
                    break listed;
                }
                assert!(Instant::now() < deadline, "the agent's job is listed");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        assert_eq!(listed["owner"]["kind"], "agent", "{listed}");
        assert_eq!(listed["owner"]["id"], agent_id.as_str(), "{listed}");
        let tick = start_tick(pid).expect("the job runs");
        let before = listed["process_id"].as_str().unwrap().to_string();

        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        let starts_before_swap = lines(&record.join("starts"));

        let kernel_pid = kernel.child.id() as i32;
        assert!(kernel_pid > 1);
        unsafe { libc::kill(kernel_pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;

        assert_eq!(
            start_tick(pid).as_deref(),
            Some(tick.as_str()),
            "the reload ended the agent's job or replaced its process"
        );
        let after = listed_job(&mut socket, &session_id, pid)
            .await
            .expect("the reloaded kernel lists the agent's job again");
        assert_eq!(after["process_id"], before.as_str(), "{after}");
        assert_eq!(after["owner"], listed["owner"], "{after}");
        let starts_after_swap = lines(&record.join("starts"));
        if starts_after_swap.len() != 2 {
            eprintln!(
                "Claude launch phases: after_first_result={starts_after_first_result:?}; before_swap={starts_before_swap:?}; after_swap={starts_after_swap:?}"
            );
            eprintln!("Claude lifecycle receipts: {:?}", claude_launch_receipts(&scratch));
        }
        assert_eq!(lines(&record.join("starts")).len(), 2, "the turn restarted");
        let stopped = request(
            &mut socket,
            json!({"StopSessionProcesses": {"session_id": session_id,
                "target": {"kind": "process", "process_id": before}}}),
        )
        .await;
        assert_eq!(
            stopped["SessionProcessesStopped"]["result"]["outcome"], "outside_end",
            "{stopped}"
        );
        std::fs::write(record.join("go"), "").unwrap();
        (pid, tick)
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while start_tick(pid).as_deref() == Some(tick.as_str()) {
        assert!(
            Instant::now() < deadline,
            "stopping the agent after the reload did not end its job"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A Codex app-server shaped like the measured one (codex-cli 0.159.3).
const FAKE_CODEX: &str = include_str!("hot_reload/fake_codex.py");

/// Two turns are handed over at once: the Codex item keeps streaming beside a
/// Claude turn that is still running.
#[test]
fn a_codex_turn_continues_beside_a_running_claude_turn() {
    codex_turn_across_a_hot_reload(false, true, Corruption::None);
}

/// One agent's part of the handover cannot be read: that agent's turn ends as
/// after a restart, with the reason in the log, and the other agent's turn
/// keeps running in its own process.
#[test]
fn a_handover_part_that_cannot_be_read_ends_only_that_agent() {
    codex_turn_across_a_hot_reload(false, true, Corruption::CodexPart);
}

/// A document no part of which can be read still leaves a kernel that serves on the
/// listening sockets it inherited: the swap becomes a restart, never a dead kernel.
#[test]
fn a_handover_that_cannot_be_read_leaves_a_kernel_that_serves() {
    codex_turn_across_a_hot_reload(false, true, Corruption::WholeDocument);
}

/// The turn may end while the kernel program is being replaced.
#[test]
fn a_hot_reload_keeps_a_codex_turn_that_ends_during_the_swap() {
    codex_turn_across_a_hot_reload(true, false, Corruption::None);
}

fn codex_turn_across_a_hot_reload(
    finish_in_gap: bool,
    beside_claude: bool,
    corruption: Corruption,
) {
    let corrupt_codex_part = corruption == Corruption::CodexPart;
    let scratch = TestTempDir::new("hr-codex");
    let record = scratch.join("record");
    std::fs::create_dir_all(&record).unwrap();
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    let codex = scratch.join("codex");
    {
        let _files = PROGRAM_FILES.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::write(
            &codex,
            format!(
                "#!/bin/sh\nexec python3 {} \"$@\"\n",
                scratch.join("fake_codex.py").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    std::fs::create_dir_all(scratch.join("codex-home")).unwrap();
    let mcp_port = free_port();
    let mut env = vec![
        ("CHARIOX_CODEX_BIN", codex.clone()),
        ("CHARIOX_FAKE_CODEX_RECORD", record.clone()),
        ("CODEX_HOME", scratch.join("codex-home")),
        ("CHARIOX_MCP_PORT", mcp_port.to_string().into()),
    ];
    if finish_in_gap {
        env.push(("CHARIOX_FAKE_CODEX_FINISH_IN_GAP", "1".into()));
    }
    // A signed-in Claude Code whose turn holds at part 200 until `go`.
    let claude_record = scratch.join("claude-record");
    if beside_claude {
        std::fs::create_dir_all(&claude_record).unwrap();
        std::fs::create_dir_all(scratch.join("claude-config")).unwrap();
        std::fs::write(
            scratch.join("claude-config/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"fixture","refreshToken":"fixture"}}"#,
        )
        .unwrap();
        let claude = scratch.join("claude");
        let _files = PROGRAM_FILES.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::write(&claude, FAKE_CLAUDE).unwrap();
        std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        env.extend([
            ("CHARIOX_CLAUDE_BIN", claude),
            ("CHARIOX_FAKE_CLAUDE_RECORD", claude_record.clone()),
            ("CLAUDE_CONFIG_DIR", scratch.join("claude-config")),
            ("XDG_CONFIG_HOME", scratch.join("config")),
            ("XDG_STATE_HOME", scratch.join("state")),
            ("XDG_CACHE_HOME", scratch.join("cache")),
        ]);
    }
    let kernel = start_laptop_kernel(&scratch, &env);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let started_before_the_swap = runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let spawned = request(
            &mut socket,
            json!({"SpawnAgent": {"session_id": session_id, "alias": "writer",
                "provider": "codex", "model": "gpt-6-luna", "effort": "low",
                "worktree_id": null, "no_subscribe": true}}),
        )
        .await;
        let agent_id = spawned["AgentSpawned"]["agent"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_string();
        let attached = request(
            &mut socket,
            json!({"AttachToSession": {"session_id": session_id,
                "client_id": "hot-reload-test", "capability_level": "FullTerminal"}}),
        )
        .await;
        let attachment_id = attached["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{attached}"))
            .to_string();
        // The browser focuses the agent pane, which grants the agent the
        // user's computer tools.
        let focus = json!({"FocusAgent": {"session_id": session_id, "agent_id": agent_id}});
        request(&mut socket, focus.clone()).await;
        let mut claude_focus = None;
        if beside_claude {
            let spawned = request(
                &mut socket,
                json!({"SpawnAgent": {"session_id": session_id, "alias": "counter",
                    "provider": "claude", "model": "claude-haiku-5-5", "effort": null,
                    "worktree_id": null, "no_subscribe": true}}),
            )
            .await;
            let claude_id = spawned["AgentSpawned"]["agent"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("{spawned}"))
                .to_string();
            // The user looks at Claude now; Codex keeps its grant meanwhile.
            let focus_claude =
                json!({"FocusAgent": {"session_id": session_id, "agent_id": claude_id}});
            request(&mut socket, focus_claude.clone()).await;
            claude_focus = Some(focus_claude);
            request(
                &mut socket,
                json!({"SubmitPrompt": {"session_id": session_id, "attachment_id": attachment_id,
                    "target_agent_id": claude_id, "prompt": "write sixteen parts", "attachments": []}}),
            )
            .await;
            let deadline = Instant::now() + Duration::from_secs(60);
            while lines(&claude_record.join("parts")).len() < 200 {
                assert!(Instant::now() < deadline, "the Claude turn did not start");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        request(
            &mut socket,
            json!({"SubmitPrompt": {"session_id": session_id, "attachment_id": attachment_id,
                "target_agent_id": agent_id, "prompt": "write four hundred parts", "attachments": []}}),
        )
        .await;

        // Install the new program first: the upgrade then only signals.
        let installed = scratch.join("bin/chariox-kernel");
        install_next_program(&installed, corruption);
        // Upgrade while the item streams; watch what the session shows of it.
        let started = Instant::now();
        let mut shown = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        while lines(&record.join("parts")).len() < 100 {
            if Instant::now() >= deadline {
                let history = request(
                    &mut socket,
                    json!({"GetSessionHistoryOutline": {"session_id": session_id,
                        "agent_ids": [agent_id], "include_prefetched_content": true}}),
                )
                .await;
                panic!("the turn did not start streaming: {history}");
            }
            note_shown_parts(&mut socket, &session_id, &agent_id, started, &mut shown).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // While focused, the agent loads the user's Computer tools (Linux
        // only) and lists them, as Codex does. Beside Claude the user then
        // looks at Claude again, so Codex cannot load them again: only the
        // handover keeps them.
        let computer = cfg!(target_os = "linux");
        if computer {
            request(&mut socket, focus.clone()).await;
            let loaded = codex_tools(
                &record,
                "load",
                json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": "chariox.load_kernel_computer", "arguments": {}}}),
            )
            .await;
            assert!(
                loaded["result"]["isError"] != true && loaded["error"].is_null(),
                "{loaded}"
            );
            codex_tools(
                &record,
                "listed",
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
            )
            .await;
            if let Some(focus_claude) = &claude_focus {
                request(&mut socket, focus_claude.clone()).await;
            }
        }
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        let started_before_the_swap = app_servers_beyond_usage_reads(&record);
        std::fs::write(record.join("swap"), "").unwrap();
        let signalled = epoch_ms();
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;

        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        // A viewer that attaches after the swap, as a browser does.
        let late = request(
            &mut socket,
            json!({"AttachToSession": {"session_id": session_id,
                "client_id": "late-viewer", "capability_level": "FullTerminal"}}),
        )
        .await;
        let late_id = late["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{late}"))
            .to_string();
        if corruption == Corruption::WholeDocument {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !std::fs::read_dir(scratch.join("logs")).unwrap().any(|file| {
                std::fs::read_to_string(file.unwrap().path())
                    .unwrap()
                    .contains("the handover could not be read")
            }) {
                assert!(Instant::now() < deadline, "no reason was logged for the handover");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let captured: Value = serde_json::from_str(
                &std::fs::read_to_string(installed.with_file_name("whole-document-handover.json"))
                    .unwrap(),
            )
            .unwrap();
            let provider_pids: Vec<i32> = captured["providers"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|part| {
                    part.pointer("/process/claude/pid")
                        .or_else(|| part.pointer("/process/codex/pty/pid"))
                        .and_then(Value::as_i64)
                        .map(|p| p as i32)
                })
                .collect();
            assert!(
                provider_pids.len() >= 2,
                "expected both Claude and Codex in the captured handover: {captured}"
            );
            for old_pid in provider_pids {
                let dead_deadline = Instant::now() + Duration::from_secs(10);
                while unsafe { libc::kill(old_pid, 0) } == 0 {
                    assert!(
                        Instant::now() < dead_deadline,
                        "old provider process {old_pid} kept running after whole-document fallback"
                    );
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            #[cfg(target_os = "linux")]
            {
                let captured_fds: serde_json::Map<String, Value> = serde_json::from_str(
                    &std::fs::read_to_string(installed.with_file_name("whole-document-fds.json"))
                        .unwrap(),
                )
                .unwrap();
                let credentials_fd = captured["credentials_fd"].to_string();
                assert!(
                    captured_fds
                        .get(&credentials_fd)
                        .and_then(Value::as_str)
                        .is_some_and(|target| target.contains("memfd:chariox-handover")),
                    "expected credentials_fd {credentials_fd} in captured handover descriptors: {captured_fds:?}"
                );
                assert!(
                    captured_fds
                        .values()
                        .any(|t| t.as_str().is_some_and(|s| s.starts_with("/dev/ptmx#tty-index="))),
                    "expected Codex PTY master tty-index in captured handover descriptors: {captured_fds:?}"
                );
                let entries = match std::fs::read_dir(format!("/proc/{pid}/fd")) {
                    Ok(entries) => entries,
                    // Non-root CI cannot inspect /proc/<pid>/fd of a non-dumpable kernel; root still checks.
                    Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                        return started_before_the_swap;
                    }
                    Err(error) => panic!("cannot read /proc/{pid}/fd: {error}"),
                };
                let live_targets: Vec<String> = entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| {
                        let fd = entry.file_name();
                        let fd = fd.to_str()?;
                        let target = std::fs::read_link(entry.path()).ok()?.display().to_string();
                        // Pair /dev/ptmx with its tty-index so a fresh PTY opened during restart
                        // recovery cannot collide with a closed inherited master descriptor.
                        if target == "/dev/ptmx" {
                            if let Ok(info) =
                                std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd}"))
                            {
                                if let Some(index) = info
                                    .lines()
                                    .find_map(|line| line.strip_prefix("tty-index:"))
                                    .map(str::trim)
                                {
                                    return Some(format!("{target}#tty-index={index}"));
                                }
                            }
                        }
                        Some(target)
                    })
                    .collect();
                for (fd, target) in &captured_fds {
                    let target = target.as_str().unwrap();
                    assert!(
                        !live_targets.iter().any(|open| open == target),
                        "inherited descriptor {fd} ({target}) stayed open in kernel {pid} after whole-document fallback"
                    );
                }
            }
            return started_before_the_swap;
        }
        if corrupt_codex_part {
            // The Codex part is dropped with its reason; Claude's turn is adopted.
            let deadline = Instant::now() + Duration::from_secs(180);
            let logged = |needle: &str| {
                std::fs::read_dir(scratch.join("logs")).unwrap().any(|file| {
                    std::fs::read_to_string(file.unwrap().path())
                        .unwrap()
                        .contains(needle)
                })
            };
            while !logged("a handed-over part could not be read") {
                assert!(Instant::now() < deadline, "no reason was logged for the part");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(
                !logged("continuing a handed-over Codex turn"),
                "the damaged Codex part was adopted"
            );
            while !logged("continuing a handed-over Claude") {
                assert!(Instant::now() < deadline, "the Claude turn was not adopted");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            std::fs::write(claude_record.join("go"), "").unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            while lines(&claude_record.join("parts")).last().map(String::as_str) != Some("result 1")
            {
                assert!(Instant::now() < deadline, "the Claude turn did not complete");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            return started_before_the_swap;
        }
        // The real Codex reconnects to the kernel's tools once the new
        // program has adopted its turn; the browser then focuses the pane
        // again. The tools it already listed must not change in between.
        // The new program starts after the old one is gone; a loaded builder
        // can need several times the usual half minute.
        let deadline = Instant::now() + Duration::from_secs(180);
        let adopted = loop {
            if std::fs::read_dir(scratch.join("logs")).unwrap().any(|file| {
                std::fs::read_to_string(file.unwrap().path())
                    .unwrap()
                    .contains("continuing a handed-over Codex turn")
            }) {
                break true;
            }
            // A turn that ended in the gap may have been read to its end by
            // the old program, which settles it: nothing is left to adopt.
            if finish_in_gap
                && lines(&record.join("parts")).last().map(String::as_str) == Some("result 1")
            {
                let state = request(
                    &mut socket,
                    json!({"GetSessionState": {"session_id": session_id}}),
                )
                .await;
                // A program that has just started shows no active prompt until
                // it has restored the turn it is about to adopt; only a turn
                // its history records as completed was settled by the old one.
                let history = request(
                    &mut socket,
                    json!({"GetSessionHistoryOutline": {"session_id": session_id,
                        "agent_ids": [agent_id], "include_prefetched_content": false}}),
                )
                .await;
                let settled = history["SessionHistoryOutline"]["agents"][0]["turns"]
                    .as_array()
                    .is_some_and(|turns| {
                        turns.last().is_some_and(|turn| turn["lifecycle"] == "completed")
                    });
                if settled
                    && state["SessionState"]["session"]["prompt_states"][&agent_id]["active_prompt"]
                        .is_null()
                {
                    break false;
                }
            }
            assert!(Instant::now() < deadline, "the Codex turn was not adopted");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        if adopted {
            let mut tools = tokio::net::TcpStream::connect(("127.0.0.1", mcp_port))
                .await
                .unwrap();
            tokio::io::AsyncWriteExt::write_all(
                &mut tools,
                b"GET /mcp HTTP/1.1\r\nhost: 127.0.0.1\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();
            let mut answer = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(&mut tools, &mut answer)
                .await
                .unwrap();
            if computer {
                let listed = codex_tools(
                    &record,
                    "list",
                    json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}}),
                )
                .await;
                assert!(
                    listed["result"]["tools"]
                        .as_array()
                        .is_some_and(|tools| tools
                            .iter()
                            .any(|tool| tool["name"] == "chariox.kernel_computer")),
                    "the adopted run lost the Computer tools it loaded: {listed}"
                );
            }
        }
        request(&mut socket, focus).await;
        let mut live_parts = 0;
        let mut live_before_result = 0;
        std::fs::write(record.join("go"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let pumped = request(
                &mut socket,
                json!({"PumpTerminalOutput": {"session_id": session_id, "attachment_id": late_id}}),
            )
            .await;
            let bytes: Vec<u8> = pumped["TerminalOutput"]["records"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|record| record["bytes"].as_array().cloned().unwrap_or_default())
                .filter_map(|byte| byte.as_u64().map(|byte| byte as u8))
                .collect();
            live_parts += String::from_utf8_lossy(&bytes).matches("turn-1-part-").count();
            if lines(&record.join("parts")).last().map(String::as_str) != Some("result 1") {
                live_before_result = live_parts;
            }
            note_shown_parts(&mut socket, &session_id, &agent_id, started, &mut shown).await;
            let state = request(
                &mut socket,
                json!({"GetSessionState": {"session_id": session_id}}),
            )
            .await;
            let settled = state["SessionState"]["session"]["prompt_states"][&agent_id]
                ["active_prompt"]
                .is_null();
            if settled
                && lines(&record.join("parts")).last().map(String::as_str) == Some("result 1")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the turn did not complete: {state}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let mut swap_stall = None;
        if !finish_in_gap {
            // The late viewer gets the parts live, not only once the turn ends.
            assert!(
                live_before_result >= 50,
                "a viewer attached after the swap got {live_before_result} parts live ({live_parts} in all)"
            );
            // The swap: from the signal until the new program continues the
            // turn (the old program stops, the new one starts and adopts it).
            let continued = logged_at(&scratch, "continuing a handed-over Codex turn");
            let swap = Duration::from_millis(continued.saturating_sub(signalled));
            // From the last part shown before the swap to the first after it,
            // and between any two later ones, no longer than the swap (plus
            // this test's 100 ms polling and the output pump's cadence).
            let stall = shown
                .windows(2)
                .map(|pair| pair[1].0 - pair[0].0)
                .max()
                .unwrap();
            assert!(
                stall <= swap + Duration::from_secs(1),
                "the item stood still for {stall:?}; the swap took {swap:?}: {shown:?}"
            );
            swap_stall = Some((swap, stall));
        }
        let history = request(
            &mut socket,
            json!({"GetSessionHistoryOutline": {"session_id": session_id,
                "agent_ids": [agent_id], "include_prefetched_content": true}}),
        )
        .await
        .to_string();
        std::fs::write(scratch.join("history.json"), &history).unwrap();
        // Every part once and in order, including those streamed during the swap.
        let mut previous = 0;
        for part in 1..=450 {
            let needle = format!("turn-1-part-{part} ");
            assert_eq!(
                history.matches(&needle).count(),
                1,
                "part {part} is not in history once: {history}"
            );
            let at = history.find(&needle).unwrap();
            assert!(at > previous, "part {part} is out of order: {history}");
            previous = at;
        }
        assert!(!history.contains("interrupted"), "{history}");
        // A tool catalog change would continue the finished turn about 12 s
        // after it, on a reloaded app-server.
        let watched = Instant::now();
        while watched.elapsed() < Duration::from_secs(20) {
            let state = request(
                &mut socket,
                json!({"GetSessionState": {"session_id": session_id}}),
            )
            .await;
            assert!(
                state["SessionState"]["session"]["prompt_states"][&agent_id]["active_prompt"]
                    .is_null()
                    && lines(&record.join("prompts")) == ["prompt 1"]
                    && app_servers_beyond_usage_reads(&record) == started_before_the_swap,
                "the agent got another turn after the handed-over one: {state}"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        // The Claude turn beside it was handed over too: it completes in the process
        // that started it, with every part once.
        let mut claude_measure = Value::Null;
        if beside_claude {
            let went = Instant::now();
            std::fs::write(claude_record.join("go"), "").unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            while lines(&claude_record.join("parts")).last().map(String::as_str) != Some("result 1")
            {
                assert!(Instant::now() < deadline, "the Claude turn did not complete");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let claude_parts = lines(&claude_record.join("parts"));
            assert_eq!(
                claude_parts.iter().filter(|line| line.starts_with("part ")).count(),
                400,
                "the Claude turn lost or repeated parts: {claude_parts:?}"
            );
            claude_measure = json!({
                "process_starts": lines(&claude_record.join("starts")).len(),
                "prompts": lines(&claude_record.join("prompts")).len(),
                "parts": 400,
                "turn_completed_after_release_ms": went.elapsed().as_millis() as u64,
            });
        }
        // The drill reads this: per agent, what the swap cost.
        if let Some(path) = std::env::var_os("CHARIOX_HOT_RELOAD_MEASURE") {
            let (swap, stall) = swap_stall.unzip();
            let measure = json!({
                "codex": {
                    "turn_completed": true,
                    "parts_in_history": 450,
                    "app_server_starts_after_swap": app_servers_beyond_usage_reads(&record)
                        .len() - started_before_the_swap.len(),
                    "swap_ms": swap.map(|d| d.as_millis() as u64),
                    "longest_stall_ms": stall.map(|d| d.as_millis() as u64),
                },
                "claude": claude_measure,
            });
            std::fs::write(path, serde_json::to_vec_pretty(&measure).unwrap()).unwrap();
        }
        started_before_the_swap
    });
    if corruption == Corruption::WholeDocument {
        return;
    }
    if corrupt_codex_part {
        // Claude Code was not restarted: one process got its prompt once.
        assert_eq!(lines(&claude_record.join("starts")).len(), 1);
        assert_eq!(lines(&claude_record.join("prompts")), ["prompt 1"]);
        return;
    }
    // One app-server ran the whole turn, and it got the prompt once.
    assert_eq!(lines(&record.join("prompts")), ["prompt 1"]);
    // The new program starts no app-server but its usage timer's: one would
    // hold the kernel while it boots (1.7 s for the real Codex) and delay
    // every handed-over turn.
    assert_eq!(
        app_servers_beyond_usage_reads(&record),
        started_before_the_swap,
        "a Codex app-server started after the hot reload: {:?}",
        lines(&record.join("calls"))
    );
    // On one connection: the thread was started once and never resumed.
    let threads = lines(&record.join("threads"));
    assert_eq!(threads.len(), 1, "{threads:?}");
    assert!(threads[0].starts_with("thread/start "), "{threads:?}");
}

/// The fake Codex app-servers started for anything but the kernel's usage
/// timer (989de4d0cd) and model discovery: its account endpoint, which the fake
/// marks as launched for no provider run before any request reaches it, and
/// which only reads rate limits, usage, the account and the model list. Every
/// other start counts, whether or not anything ever called it.
fn app_servers_beyond_usage_reads(record: &Path) -> Vec<String> {
    let calls = lines(&record.join("calls"));
    lines(&record.join("starts"))
        .into_iter()
        .filter(|start| {
            let Some(pid) = start
                .strip_prefix("app-server ")
                .and_then(|start| start.strip_suffix(" for=account-reads"))
            else {
                return true;
            };
            let methods: Vec<&str> = calls
                .iter()
                .filter_map(|call| call.split_once(' '))
                .filter(|(caller, _)| *caller == pid)
                .map(|(_, method)| method)
                .collect();
            // Reads of usage, account and model lists start no turn.
            let read_only = |method: &&str| {
                matches!(
                    *method,
                    "initialize"
                        | "initialized"
                        | "account/rateLimits/read"
                        | "account/usage/read"
                        | "account/read"
                        | "model/list"
                )
            };
            !methods.iter().all(read_only)
        })
        .collect()
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// When the kernel first logged `message`.
fn logged_at(scratch: &Path, message: &str) -> u64 {
    logged_after(scratch, message, 0)
}

/// When the kernel first logged `message` after `after_ms`.
fn logged_after(scratch: &Path, message: &str, after_ms: u64) -> u64 {
    std::fs::read_dir(scratch.join("logs"))
        .unwrap()
        .flat_map(|file| {
            std::fs::read_to_string(file.unwrap().path())
                .unwrap()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|line| line["message"] == message)
                .filter_map(|line| line["timestamp_ms"].as_u64())
                .filter(|at| *at > after_ms)
                .collect::<Vec<_>>()
        })
        .min()
        .unwrap_or_else(|| panic!("the kernel never logged {message:?}"))
}

/// Notes when the session shows more parts of the streaming item.
/// Calls the kernel's tools as the fake Codex agent (see fake_codex.py).
/// A process an agent watches when the kernel hot-reloads still ends its wake:
/// the new program supervises it again under the same wake id, so the owner
/// hears the real exit code rather than `process_lost`.
#[test]
fn a_watched_process_still_wakes_its_agent_after_a_hot_reload() {
    let scratch = TestTempDir::new("hr-watched");
    let record = scratch.join("record");
    std::fs::create_dir_all(&record).unwrap();
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    let codex = scratch.join("codex");
    {
        let _files = PROGRAM_FILES.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::write(
            &codex,
            format!(
                "#!/bin/sh\nexec python3 {} \"$@\"\n",
                scratch.join("fake_codex.py").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    std::fs::create_dir_all(scratch.join("codex-home")).unwrap();
    let env = vec![
        ("CHARIOX_CODEX_BIN", codex.clone()),
        ("CHARIOX_FAKE_CODEX_RECORD", record.clone()),
        ("CODEX_HOME", scratch.join("codex-home")),
        ("CHARIOX_MCP_PORT", free_port().to_string().into()),
    ];
    let kernel = start_laptop_kernel(&scratch, &env);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let spawned = request(
            &mut socket,
            json!({"SpawnAgent": {"session_id": session_id, "alias": "writer",
                "provider": "codex", "model": "gpt-6-luna", "effort": "low",
                "worktree_id": null, "no_subscribe": true}}),
        )
        .await;
        let agent_id = spawned["AgentSpawned"]["agent"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_string();
        let attached = request(
            &mut socket,
            json!({"AttachToSession": {"session_id": session_id,
                "client_id": "hot-reload-test", "capability_level": "FullTerminal"}}),
        )
        .await;
        let attachment_id = attached["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{attached}"))
            .to_string();
        request(
            &mut socket,
            json!({"SubmitPrompt": {"session_id": session_id, "attachment_id": attachment_id,
                "target_agent_id": agent_id, "prompt": "write four hundred parts", "attachments": []}}),
        )
        .await;
        let deadline = Instant::now() + Duration::from_secs(60);
        while lines(&record.join("parts")).len() < 100 {
            assert!(Instant::now() < deadline, "the turn did not start streaming");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // The agent names its running turn in every Chariox tool call.
        let state = request(
            &mut socket,
            json!({"GetSessionState": {"session_id": session_id}}),
        )
        .await;
        let turn = state["SessionState"]["session"]["prompt_states"][&agent_id]["active_prompt"]
            ["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{state}"))
            .to_string();
        // The agent watches a process that outlives the swap and exits with 7.
        let started = codex_tools(
            &record,
            "watch",
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "chariox.events.process", "arguments": {
                    "work_id": turn, "origin_prompt_id": turn,
                    "label": "build", "argv": ["sh", "-c", "echo before; sleep 20; echo after; exit 7"]}}}),
        )
        .await;
        let text = started["result"]["content"][0]["text"].as_str().unwrap_or_default();
        let watched: Value = serde_json::from_str(text).unwrap_or_else(|_| panic!("{started}"));
        let wake_id = watched["wake_id"]
            .as_str()
            .unwrap_or_else(|| panic!("the process was not watched: {started}"))
            .to_string();

        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        let pid = kernel.child.id() as i32;
        std::fs::write(record.join("swap"), "").unwrap();
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;

        // The new program has adopted the agent's turn, which stays open until
        // the watch has ended.
        let deadline = Instant::now() + Duration::from_secs(180);
        while !std::fs::read_dir(scratch.join("logs")).unwrap().any(|file| {
            std::fs::read_to_string(file.unwrap().path())
                .unwrap()
                .contains("continuing a handed-over Codex turn")
        }) {
            assert!(Instant::now() < deadline, "the Codex turn was not adopted");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // The same wake ends with the process's own exit code.
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut round = 0;
        let wake = loop {
            round += 1;
            let listed = codex_tools(
                &record,
                &format!("wakes-{round}"),
                json!({"jsonrpc": "2.0", "id": 100 + round, "method": "tools/call",
                    "params": {"name": "chariox.events.wakes",
                        "arguments": {"work_id": turn, "origin_prompt_id": turn}}}),
            )
            .await;
            let text = listed["result"]["content"][0]["text"].as_str().unwrap_or_default();
            let listed: Value = serde_json::from_str(text).unwrap_or_else(|_| panic!("{listed}"));
            let wake = listed["wakes"]
                .as_array()
                .and_then(|wakes| wakes.iter().find(|w| w["id"] == wake_id.as_str()))
                .cloned()
                .unwrap_or_else(|| panic!("the watch is gone: {listed}"));
            if wake["state"] != "running" && wake["state"] != "starting" {
                break wake;
            }
            assert!(Instant::now() < deadline, "the watch never ended: {wake}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        assert_eq!(wake["state"], "exited", "{wake}");
        assert_eq!(wake["exit_code"], 7, "{wake}");
        std::fs::write(record.join("go"), "").unwrap();
    });
}

async fn codex_tools(record: &Path, name: &str, body: Value) -> Value {
    let tmp = record.join(format!("mcp-{name}.tmp"));
    std::fs::write(&tmp, body.to_string()).unwrap();
    std::fs::rename(&tmp, record.join(format!("mcp-{name}"))).unwrap();
    let out = record.join(format!("mcp-{name}.out"));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !out.exists() {
        assert!(
            Instant::now() < deadline,
            "the agent's tool call {name} got no answer"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap()
}

async fn note_shown_parts(
    socket: &mut Socket,
    session_id: &str,
    agent_id: &str,
    started: Instant,
    shown: &mut Vec<(Duration, usize)>,
) {
    let history = request(
        socket,
        json!({"GetSessionHistoryOutline": {"session_id": session_id,
            "agent_ids": [agent_id], "include_prefetched_content": true}}),
    )
    .await
    .to_string();
    let parts = history.matches("turn-1-part-").count();
    // From the first part on: the stream's start is not part of the swap.
    if parts > 0 && shown.last().is_none_or(|(_, last)| parts > *last) {
        shown.push((started.elapsed(), parts));
    }
}

/// A stand-in relay's handshake: it offers a registration challenge as the relay does.
// tungstenite's upgrade callback fixes the large `ErrorResponse` error type.
#[allow(clippy::result_large_err)]
async fn accept_as_relay(
    stream: tokio::net::TcpStream,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    tokio_tungstenite::tungstenite::Error,
> {
    tokio_tungstenite::accept_hdr_async(
        stream,
        |_: &tokio_tungstenite::tungstenite::handshake::server::Request,
         mut response: tokio_tungstenite::tungstenite::handshake::server::Response| {
            response.headers_mut().insert(
                chariox_relay::registration_proof::CHALLENGE_HEADER,
                "stand-in-relay-challenge".parse().unwrap(),
            );
            Ok(response)
        },
    )
    .await
}

async fn vault_is_unlocked(socket: &mut Socket) -> bool {
    let status = request(socket, json!({"GetCredentialVaultStatus": null})).await;
    status["CredentialVaultStatus"]["status"]["unlocked"]
        .as_bool()
        .unwrap_or_else(|| panic!("{status}"))
}

/// A hot reload is not the end of the kernel: a Vault unlocked until the kernel stops stays
/// unlocked through it, and only a real stop locks it.
#[test]
fn a_vault_unlocked_until_the_kernel_stops_survives_a_hot_reload_and_a_real_stop_locks_it() {
    let scratch = TestTempDir::new("hr-vault");
    std::fs::create_dir_all(scratch.join("home/.chariox")).unwrap();
    std::fs::write(
        scratch.join("home/.chariox/config.toml"),
        format!(
            "[credential_vault]\nbackend = \"chariox_encrypted\"\npath = \"{}\"\nservice = \"chariox\"\nunlock_policy = \"kernel_init\"\n",
            scratch.join("vault/vault.json").display()
        ),
    )
    .unwrap();
    let passphrase = "hot reload passphrase";
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut kernel = start_laptop_kernel(&scratch, &[]);
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        request(
            &mut socket,
            json!({"CreateCredentialVault": {"origin": {"kind": "passphrase", "passphrase": passphrase}}}),
        )
        .await;
        if !vault_is_unlocked(&mut socket).await {
            request(
                &mut socket,
                json!({"UnlockCredentialVault": {"passphrase": passphrase,
                    "duration": {"kind": "until_kernel_stops"}, "surface": "terminal"}}),
            )
            .await;
        }
        assert!(vault_is_unlocked(&mut socket).await, "the Vault did not unlock");
        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        let pid = kernel.child.id() as i32;
        assert!(pid > 1);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        assert!(
            vault_is_unlocked(&mut socket).await,
            "a hot reload locked the Vault: it lives until the kernel stops"
        );
    });
    // A real stop ends it: the next kernel starts with a locked Vault.
    let pid = kernel.child.id() as i32;
    unsafe { libc::kill(pid, libc::SIGTERM) };
    let deadline = Instant::now() + Duration::from_secs(30);
    while kernel.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the kernel did not stop");
        std::thread::sleep(Duration::from_millis(100));
    }
    kernel = start_laptop_kernel(&scratch, &[]);
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        assert!(
            !vault_is_unlocked(&mut socket).await,
            "a real stop left the Vault unlocked"
        );
    });
}

/// The caller's deadline for a reload: a file next to the handover, read once.
fn leave_reload_deadline(scratch: &Path, within: Duration) {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        + within;
    std::fs::write(
        scratch.join("home/.chariox/state/hot-reload-request.json"),
        json!({ "deadline_unix_ms": at.as_millis() as u64 }).to_string(),
    )
    .unwrap();
}

/// A turn whose prompt the kernel is still writing is not at a safe point. The planned reload
/// waits for the caller's deadline, then refuses: the kernel keeps running, its connections stay,
/// nothing restarts, and a second attempt once the turn is free hands the turn over.
#[cfg(target_os = "linux")]
#[test]
fn a_reload_whose_deadline_passes_with_a_busy_turn_is_refused_and_a_second_attempt_works() {
    let scratch = TestTempDir::new("hr-busy");
    let record = scratch.join("record");
    std::fs::create_dir_all(&record).unwrap();
    std::fs::write(record.join("stuck"), "").unwrap();
    let claude = scratch.join("claude");
    std::fs::write(&claude, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(scratch.join("claude-config")).unwrap();
    std::fs::write(
        scratch.join("claude-config/.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture","refreshToken":"fixture"}}"#,
    )
    .unwrap();
    let env = vec![
        ("CHARIOX_CLAUDE_BIN", claude.clone()),
        ("CHARIOX_FAKE_CLAUDE_RECORD", record.clone()),
        ("CLAUDE_CONFIG_DIR", scratch.join("claude-config")),
        ("XDG_CONFIG_HOME", scratch.join("config")),
        ("XDG_STATE_HOME", scratch.join("state")),
        ("XDG_CACHE_HOME", scratch.join("cache")),
    ];
    let kernel = start_kernel_with(&scratch, &env);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        let project = scratch.join("project").display().to_string();
        let created = request(
            &mut socket,
            json!({"CreateSession": {"workspace_id": project, "worktree_id": project,
                "alias": null, "slice_ref": null, "no_subscribe": true}}),
        )
        .await;
        let session_id = created["SessionCreated"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let spawned = request(
            &mut socket,
            json!({"SpawnAgent": {"session_id": session_id, "alias": "writer",
                "provider": "claude", "model": "claude-haiku-5-5", "effort": null,
                "worktree_id": null, "no_subscribe": true}}),
        )
        .await;
        let agent_id = spawned["AgentSpawned"]["agent"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_string();
        let attached = request(
            &mut socket,
            json!({"AttachToSession": {"session_id": session_id,
                "client_id": "hot-reload-test", "capability_level": "FullTerminal"}}),
        )
        .await;
        let attachment_id = attached["SessionAttached"]["attachment"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{attached}"))
            .to_string();
        // Larger than a pipe holds: the write waits for a process that reads nothing yet.
        let prompt = format!("write sixteen parts {}", "x".repeat(1 << 20));
        let mut submitting = connect(&kernel, Duration::from_secs(60)).await;
        let (session, attachment, agent) =
            (session_id.clone(), attachment_id.clone(), agent_id.clone());
        let submit = tokio::spawn(async move {
            request_result(
                &mut submitting,
                json!({"SubmitPrompt": {"session_id": session, "attachment_id": attachment,
                    "target_agent_id": agent, "prompt": prompt, "attachments": []}}),
            )
            .await
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        while lines(&record.join("starts")).is_empty() {
            assert!(Instant::now() < deadline, "Claude Code did not start");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;

        // The caller's deadline is 3 s away; the turn stays busy.
        let pid = kernel.child.id() as i32;
        let asked = Instant::now();
        leave_reload_deadline(&scratch, Duration::from_secs(3));
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        let refusal = loop {
            let log: String = std::fs::read_dir(scratch.join("logs"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(line) = log
                .lines()
                .find(|line| line.contains("hot reload refused; the kernel keeps running"))
            {
                break line.to_string();
            }
            assert!(
                asked.elapsed() < Duration::from_secs(30),
                "no refusal: {log}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert!(
            asked.elapsed() >= Duration::from_millis(2500),
            "it refused before the caller's deadline: {:?}",
            asked.elapsed()
        );
        assert!(
            refusal.contains("running agent turns are busy"),
            "{refusal}"
        );
        assert!(refusal.contains("every agent keeps running"), "{refusal}");
        // Same kernel, same program, same connections, no restart.
        assert!(kernel_still_running(&kernel));
        let state = request(
            &mut socket,
            json!({"GetSessionState": {"session_id": session_id}}),
        )
        .await;
        assert!(state.get("SessionState").is_some(), "{state}");
        assert_eq!(
            lines(&record.join("starts")).len(),
            1,
            "Claude Code was restarted"
        );

        // The turn is free again; the second attempt hands it over.
        std::fs::write(record.join("unstick"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(60), submit)
            .await
            .expect("the submission was answered")
            .unwrap()
            .expect("the prompt was accepted");
        let deadline = Instant::now() + Duration::from_secs(60);
        while lines(&record.join("parts")).len() < 40 {
            assert!(
                Instant::now() < deadline,
                "the turn did not start streaming"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        leave_reload_deadline(&scratch, Duration::from_secs(30));
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        let mut socket = connect(&kernel, Duration::from_secs(60)).await;
        std::fs::write(record.join("go"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while lines(&record.join("parts")).last().map(String::as_str) != Some("result 1") {
            assert!(Instant::now() < deadline, "the turn did not complete");
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let state = request(
            &mut socket,
            json!({"GetSessionState": {"session_id": session_id}}),
        )
        .await;
        assert!(state.get("SessionState").is_some(), "{state}");
    });
    assert_eq!(
        lines(&record.join("starts")).len(),
        1,
        "Claude Code was restarted"
    );
    assert_eq!(lines(&record.join("prompts")), ["prompt 1"]);
    assert_runs(kernel.child.id(), &scratch.join("bin/chariox-kernel"));
}

fn kernel_still_running(kernel: &Kernel) -> bool {
    unsafe { libc::kill(kernel.child.id() as i32, 0) == 0 }
}

/// Row 2519: a hot-reload test whose setup panics after copying the kernel
/// binary must leave no scratch directory behind.
#[test]
fn hot_reload_scratch_is_removed_when_setup_panics() {
    let probe = TestTempDir::new("hr-panic-probe");
    let source = probe.join("dummy-kernel");
    std::fs::write(&source, b"not-an-elf").unwrap();
    let scratch_path = std::sync::Mutex::new(None::<PathBuf>);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let scratch = TestTempDir::new("hr-codex");
        *scratch_path.lock().unwrap() = Some(scratch.to_path_buf());
        std::fs::create_dir_all(scratch.join("bin")).unwrap();
        let installed = scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&source, staged).unwrap();
            },
            &installed,
        );
        assert!(
            installed.exists(),
            "copied binary should exist before panic"
        );
        panic!("simulated setup failure before Kernel construction");
    }));
    assert!(result.is_err(), "expected simulated setup panic");
    let path = scratch_path
        .into_inner()
        .unwrap()
        .expect("scratch path recorded");
    assert!(
        !path.exists(),
        "TestTempDir should remove scratch directory {} after panic",
        path.display()
    );
}
