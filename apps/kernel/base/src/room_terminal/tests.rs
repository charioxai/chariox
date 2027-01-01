// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Real PTYs and the user's real shell.

use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::events::{FinishBinding, OutputMatcher};
use super::service::enters;
use super::*;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        // Tests start in the same millisecond; the counter keeps their
        // directories apart so one test's cleanup cannot remove another's.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "chariox-room-terminal-{}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn agent(id: &str) -> TerminalActor {
    TerminalActor::Agent(id.to_string())
}

#[derive(Default)]
struct FakeEvents(Mutex<Vec<RoomTerminalEvent>>);

impl CompletionEvents for FakeEvents {
    fn deliver(&self, event: RoomTerminalEvent) {
        self.0.lock().unwrap().push(event);
    }
}

impl FakeEvents {
    fn fired(&self, wake_id: &str) -> Vec<RoomTerminalEvent> {
        let all = self.0.lock().unwrap();
        all.iter()
            .filter(|event| event.wake_id == wake_id)
            .cloned()
            .collect()
    }
}

fn service(root: &Path) -> RoomTerminalService {
    service_with_events(root, Arc::new(FakeEvents::default()))
}

fn service_with_events(root: &Path, events: Arc<FakeEvents>) -> RoomTerminalService {
    let service = RoomTerminalService::new(root.join("terminals")).unwrap();
    let weak = Arc::downgrade(&events);
    service.bind_events(weak);
    service
}

fn owner(wake_id: &str, agent_id: &str) -> WatchOwner {
    WatchOwner {
        wake_id: wake_id.to_string(),
        agent_id: agent_id.to_string(),
    }
}

fn open(service: &RoomTerminalService, directory: &Path) -> RoomTerminalSummary {
    service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: directory.to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: None,
        })
        .expect("terminal opens")
}

async fn until<F: Future<Output = bool>>(what: &str, mut check: impl FnMut() -> F) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !check().await {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn screen_has(service: &RoomTerminalService, terminal_id: &str, text: &str) -> bool {
    service.pump_once();
    let snapshot = service.snapshot("room-1", terminal_id).unwrap();
    snapshot.screen_text.contains(text) || snapshot.scrollback_text.contains(text)
}

async fn type_as(
    service: &RoomTerminalService,
    terminal_id: &str,
    actor: &TerminalActor,
    input: &str,
) -> RoomTerminalInputResult {
    service
        .input("room-1", terminal_id, actor, input.as_bytes())
        .await
        .expect("input is admitted or refused")
}

#[tokio::test]
async fn opens_the_login_shell_in_the_project_folder() {
    let root = TempDir::new();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let service = service(root.path());
    let terminal = open(&service, &project);
    let id = &terminal.terminal_id;
    assert_eq!(terminal.working_directory, project.display().to_string());

    type_as(
        &service,
        id,
        &TerminalActor::User,
        "pwd; shopt -q login_shell && echo LOGIN-$((6*7))\r",
    )
    .await;
    until("pwd and login shell", || async {
        screen_has(&service, id, "LOGIN-42").await && screen_has(&service, id, "project").await
    })
    .await;
    service.end_scope("room-1");
}

/// Restores `HOME` when the test ends, whichever way it ends.
struct RestoreHome(Option<std::ffi::OsString>);

impl Drop for RestoreHome {
    fn drop(&mut self) {
        match self.0.take() {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn an_agent_may_type_while_the_login_files_still_run() {
    let _environment = crate::env_lock::lock();
    let root = TempDir::new();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let running = home.join("profile-running");
    std::fs::write(
        home.join(".bash_profile"),
        format!("sleep 0.3\ntouch '{}'\nsleep 2\n", running.display()),
    )
    .unwrap();
    let _home = RestoreHome(std::env::var_os("HOME"));
    std::env::set_var("HOME", &home);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let service = service(root.path());
            let id = open(&service, root.path()).terminal_id;
            until("a login file to hold the foreground", || async {
                running.exists()
            })
            .await;
            // The `touch` has returned and `sleep 2` is starting: a program the
            // login files started holds the foreground, and nobody ran it.
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(service.list("room-1")[0].driver, RoomTerminalDriver::Free);
            let sent = type_as(&service, &id, &agent("a"), "echo STARTED-$((6*7))\r").await;
            assert!(sent.accepted, "input refused: {:?}", sent.refusal);
            until("the line to run once the prompt appears", || async {
                screen_has(&service, &id, "STARTED-42").await
            })
            .await;
            until("the terminal to be free again", || async {
                service.pump_once();
                service.list("room-1")[0].driver == RoomTerminalDriver::Free
            })
            .await;
            service.end_scope("room-1");
        });
}

#[test]
fn a_submitted_line_owns_the_terminal_before_the_shell_starts_it() {
    let _environment = crate::env_lock::lock();
    let root = TempDir::new();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let login = root.path().join("login");
    let release_login = root.path().join("release-login");
    let release_command = root.path().join("release-command");
    std::fs::write(
        home.join(".bash_profile"),
        "touch login\nfor ((i=0; i<500; i++)); do\n  [ ! -e release-login ] || break\n  sleep 0.02\ndone\n",
    )
    .unwrap();
    let _home = RestoreHome(std::env::var_os("HOME"));
    std::env::set_var("HOME", &home);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let service = service(root.path());
            service.use_shell_for_test("/bin/bash");
            let id = open(&service, root.path()).terminal_id;
            let first = agent("a");
            let second = agent("b");
            until("the shell to reach the login file", || async { login.exists() }).await;
            let started = type_as(
                &service,
                &id,
                &first,
                "echo READY-$((6*7)); for ((i=0; i<500; i++)); do [ ! -e release-command ] || break; sleep 0.02; done\r",
            )
            .await;
            assert!(started.accepted, "{started:?}");

            let blocked = type_as(&service, &id, &second, "echo TOO-EARLY\r").await;
            assert_eq!(blocked.refusal.as_deref(), Some("busy (driven by a)"));
            assert_eq!(started.driver, RoomTerminalDriver::Busy { driven_by: first });

            std::fs::write(&release_login, "").unwrap();
            until("the first agent's command to start", || {
                screen_has(&service, &id, "READY-42")
            })
            .await;
            let blocked = type_as(&service, &id, &second, "echo TOO-EARLY\r").await;
            assert_eq!(blocked.refusal.as_deref(), Some("busy (driven by a)"));

            std::fs::write(&release_command, "").unwrap();
            until("the shell to return to the prompt", || async {
                service.pump_once();
                service.list("room-1")[0].driver == RoomTerminalDriver::Free
            })
            .await;
            assert!(type_as(&service, &id, &second, "true\r").await.accepted);
            service.end_scope("room-1");
        });
}

#[tokio::test]
async fn a_completed_continuation_releases_terminal_ownership() {
    let root = TempDir::new();
    let service = service(root.path());
    service.use_shell_for_test("/bin/bash");
    let id = open(&service, root.path()).terminal_id;
    let terminal_owner = service.terminal_for_test(&id);
    until("the first prompt", || async {
        service.pump_once();
        terminal_owner.lock().terminal.mark_tracking
    })
    .await;

    let first = agent("a");
    let second = agent("b");
    assert!(
        type_as(&service, &id, &first, "if true; then\r")
            .await
            .accepted
    );
    // Quiet at a continuation prompt still leaves the submitted line with A.
    tokio::time::sleep(Duration::from_millis(650)).await;
    let blocked = type_as(&service, &id, &second, "true\r").await;
    assert_eq!(blocked.refusal.as_deref(), Some("busy (driven by a)"));

    assert!(
        type_as(&service, &id, &first, "echo continuation-$((6*7)); fi\r",)
            .await
            .accepted
    );
    until("the completed command's output", || {
        screen_has(&service, &id, "continuation-42")
    })
    .await;
    until("the shell to report completion", || async {
        service.pump_once();
        let state = terminal_owner.lock();
        state.terminal.commands_started > 0 && !state.terminal.command_in_flight
    })
    .await;
    assert!(type_as(&service, &id, &first, " ").await.accepted);
    until("the completed command to release its driver", || async {
        service.pump_once();
        service.list("room-1")[0].driver == RoomTerminalDriver::Free
    })
    .await;
    assert!(!terminal_owner.has_running_work());
    assert!(type_as(&service, &id, &second, "true\r").await.accepted);
    service.end_scope("room-1");
}

/// zsh installs its finish hook while the first prompt's hooks run, so the
/// first mark it reports is the start of the first command.
#[test]
fn the_first_command_ends_the_startup_window_without_a_prompt_mark() {
    use super::store::TerminalRecord;
    use super::terminal::Terminal;
    let record = TerminalRecord {
        terminal_id: "t".to_string(),
        scope: TerminalScope::room("room-1"),
        title: "zsh".to_string(),
        program: "/bin/zsh".to_string(),
        working_directory: "/".to_string(),
        cols: 100,
        rows: 30,
        opened_by: TerminalActor::User,
        command: None,
        user_interacted: false,
        created_at_ms: 0,
        ended: None,
        ended_at_ms: None,
        scrollback_text: String::new(),
        screen_text: String::new(),
    };
    let mut terminal = Terminal::running(record, "run".to_string(), None, true);
    let now = Instant::now();
    assert!(terminal.starting(now));
    terminal.apply_output(b"\x1b]133;C\x07", now);
    assert!(
        !terminal.starting(now),
        "a started command is not a login file"
    );
    assert!(terminal.is_busy(&crate::pty::PtyManager::new()));
}

#[tokio::test]
async fn a_program_started_right_after_login_refuses_other_agents() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let sent = type_as(&service, &id, &agent("a"), "sleep 3\r").await;
    assert!(sent.accepted, "input refused: {:?}", sent.refusal);
    until("the first program to hold the terminal", || async {
        service.pump_once();
        service.list("room-1")[0].driver
            == RoomTerminalDriver::Busy {
                driven_by: agent("a"),
            }
    })
    .await;
    let other = type_as(&service, &id, &agent("b"), "echo INTRUDER\r").await;
    assert!(
        !other.accepted,
        "a running program took input from another agent"
    );
    service.end_scope("room-1");
}

#[test]
fn a_queued_line_is_not_finished_by_the_login_files_helpers() {
    let _environment = crate::env_lock::lock();
    let root = TempDir::new();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let running = home.join("profile-running");
    std::fs::write(
        home.join(".bash_profile"),
        format!("sleep 0.3\ntouch '{}'\nsleep 2\n", running.display()),
    )
    .unwrap();
    let _home = RestoreHome(std::env::var_os("HOME"));
    std::env::set_var("HOME", &home);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let service = service(root.path());
            let id = open(&service, root.path()).terminal_id;
            until("a login file to hold the foreground", || async {
                running.exists()
            })
            .await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let sent = type_as(&service, &id, &agent("a"), "sleep 5; echo DONE-$((6*7))\r").await;
            assert!(sent.accepted, "input refused: {:?}", sent.refusal);
            let offset = service.snapshot("room-1", &id).unwrap().output_offset;
            let pump = service.clone();
            let pumping = tokio::spawn(async move {
                loop {
                    pump.pump_once();
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
            let waited = service
                .wait(
                    "room-1",
                    &id,
                    "a",
                    vec![RoomTerminalWatch::Finished],
                    Some(offset),
                    Duration::from_secs(25),
                )
                .await
                .unwrap();
            pumping.abort();
            assert!(matches!(
                waited.fired,
                Some(RoomTerminalEventKind::Finished { .. })
            ));
            assert!(
                waited.screen_text.contains("DONE-42"),
                "the wait ended before the queued command: {}",
                waited.screen_text
            );
            service.end_scope("room-1");
        });
}

#[tokio::test]
async fn one_driver_rule_protects_a_foreground_program() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;

    assert!(
        type_as(
            &service,
            &id,
            &agent("a"),
            "sh -c 'echo terminal-ready-$((6*7)); exec cat'\r",
        )
        .await
        .accepted
    );
    until("cat's command to start", || {
        screen_has(&service, &id, "terminal-ready-42")
    })
    .await;
    until("cat to own the foreground", || async {
        service.pump_once();
        service.list("room-1")[0].driver
            == RoomTerminalDriver::Busy {
                driven_by: agent("a"),
            }
    })
    .await;

    let refused = type_as(&service, &id, &agent("b"), "echo intruder\r").await;
    assert!(!refused.accepted);
    assert_eq!(refused.refusal.as_deref(), Some("busy (driven by a)"));
    assert!(
        type_as(&service, &id, &TerminalActor::User, "from-the-user\r")
            .await
            .accepted
    );
    until("the user's text to echo", || async {
        screen_has(&service, &id, "from-the-user").await
    })
    .await;
    assert!(!service
        .snapshot("room-1", &id)
        .unwrap()
        .screen_text
        .contains("intruder"));

    assert!(type_as(&service, &id, &agent("a"), "\u{4}").await.accepted);
    until("cat to exit", || async {
        service.pump_once();
        service.list("room-1")[0].driver == RoomTerminalDriver::Free
    })
    .await;
    assert!(
        type_as(&service, &id, &agent("b"), "echo b-types-now\r")
            .await
            .accepted
    );
    until("b's command", || async {
        screen_has(&service, &id, "b-types-now").await
    })
    .await;
    service.end_scope("room-1");
}

#[test]
fn every_enter_at_a_prompt_is_a_submission() {
    assert_eq!(enters(b"cat"), 0, "typing without a line break");
    assert_eq!(enters(b"\r"), 1, "Enter on text typed earlier, or empty");
    assert_eq!(enters(b"\x1b[A\r"), 1, "a recalled line");
    assert_eq!(enters(b"true\r\n"), 1, "a CRLF is one line break");
    assert_eq!(enters(b"a\rb\n\nc"), 3, "the last is still being typed");
    assert_eq!(
        enters(b"\x1b[200~a\nb\r\x1b[201~\r"),
        1,
        "a paste in brackets is one line"
    );
}

/// Types each input in turn (on the login shell, or on `shell` when given),
/// then returns, per pid file the inputs write, whether the kernel may hold
/// that command for room.
async fn who_owns(
    shell: Option<&str>,
    inputs: &[(&TerminalActor, String)],
    pid_files: &[&str],
) -> Vec<bool> {
    let root = TempDir::new();
    let service = service(root.path());
    if let Some(shell) = shell {
        service.use_shell_for_test(shell);
    }
    let id = open(&service, root.path()).terminal_id;
    let run_id = service
        .terminal_for_test(&id)
        .lock_open()
        .unwrap()
        .terminal
        .run_id
        .clone()
        .unwrap();
    // The pid files are named in the inputs through `{dir}`.
    // A shell without marks can run foreground programs from its login files.
    // Prove it has read a command before testing who owns subsequent input.
    assert!(
        type_as(
            &service,
            &id,
            &TerminalActor::User,
            "printf 'READY-%s\\n' 42\r"
        )
        .await
        .accepted
    );
    until("the shell to read input", || {
        screen_has(&service, &id, "READY-42")
    })
    .await;
    // The output appears before the shell reports the command finished; an
    // input in between would find the terminal still driven by the person.
    until("the shell to be back at its prompt", || async {
        service.pump_once();
        service.list("room-1")[0].driver == RoomTerminalDriver::Free
    })
    .await;
    let sampling = crate::runtime::process_resources::pause_sampling_for_key(&run_id);
    let dir = root.path().display().to_string();
    for (actor, input) in inputs {
        let mut input = input.replace("{dir}", &dir);
        // `{after NAME}` holds an input back until the command before it has
        // launched what writes the pid file NAME.
        if let Some(rest) = input.strip_prefix("{after ") {
            let (name, text) = rest.split_once('}').expect("a closing brace");
            let file = root.path().join(name);
            until("the earlier command to be launched", || async {
                file.exists()
            })
            .await;
            input = text.to_string();
        }
        if let TerminalActor::Agent(_) = actor {
            until("the submitting agent to be allowed to type", || async {
                service.pump_once();
                match &service.list("room-1")[0].driver {
                    RoomTerminalDriver::Free => true,
                    RoomTerminalDriver::Busy { driven_by } => driven_by == *actor,
                }
            })
            .await;
        }
        assert!(
            type_as(&service, &id, actor, &input).await.accepted,
            "an input was refused, so the race did not happen"
        );
    }
    let mut pids = Vec::new();
    for name in pid_files {
        let file = root.path().join(name);
        let pid = || {
            std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
        };
        until("the command to be launched", || async { pid().is_some() }).await;
        let pid = pid().unwrap();
        assert!(pid > 1 && i32::try_from(pid).is_ok(), "a child PID");
        assert_eq!(
            crate::runtime::process_resources::command_holdable_for_key(&run_id, pid),
            None,
            "the sampler must not see the job before the next submission"
        );
        pids.push(pid);
    }
    drop(sampling);
    let mut owners = Vec::new();
    for &pid in &pids {
        let deadline = Instant::now() + Duration::from_secs(15);
        let owner = loop {
            if let Some(holdable) =
                crate::runtime::process_resources::command_holdable_for_key(&run_id, pid)
            {
                break Some(holdable);
            }
            if Instant::now() > deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        owners.push(owner);
    }
    for pid in pids {
        // SAFETY: the positive PID of a command this test started; never a group.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
    service.end_scope("room-1");
    owners
        .into_iter()
        .map(|owner| owner.expect("the sampler never saw the command"))
        .collect()
}

/// The shells that report their job table: the login shell (bash), and zsh where the host has
/// one (`CHARIOX_TEST_ZSH`, else /usr/bin/zsh). A builder without zsh runs the bash cases only.
fn integrated_shells(root: &Path) -> Vec<Option<String>> {
    let zsh = std::env::var("CHARIOX_TEST_ZSH").unwrap_or_else(|_| "/usr/bin/zsh".into());
    if !Path::new(&zsh).exists() {
        return vec![None];
    }
    // Keep the real integration .zshenv, but give it only our startup files.
    // Global rc files can run compinit and consume typed input with a prompt.
    let startup = root.join("zsh-startup");
    std::fs::create_dir_all(&startup).unwrap();
    std::fs::write(startup.join(".zshenv"), "unsetopt GLOBAL_RCS\n").unwrap();
    let quote = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
    let wrapper = root.join("zsh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexport CHARIOX_ORIG_ZDOTDIR={}\nexec {} \"$@\"\n",
            quote(startup.to_str().unwrap()),
            quote(&zsh),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    vec![None, Some(wrapper.to_str().unwrap().to_string())]
}

/// A background job's line, then a second line accepted before the shell
/// launches the first.
async fn who_owns_the_job_two_lines_launch(first: &TerminalActor, second: &TerminalActor) -> bool {
    who_owns(
        None,
        &[
            (first, "sleep 120 & echo $! > '{dir}/job'\r".to_string()),
            (second, "true\r".to_string()),
        ],
        &["job"],
    )
    .await[0]
}

#[tokio::test]
async fn a_hot_reload_hands_over_who_launched_the_terminals_commands() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let run_id = service
        .terminal_for_test(&id)
        .lock_open()
        .unwrap()
        .terminal
        .run_id
        .clone()
        .unwrap();
    let job = root.path().join("job");
    type_as(
        &service,
        &id,
        &TerminalActor::User,
        &format!("sleep 120 & echo $! > '{}'\r", job.display()),
    )
    .await;
    until("the job to be launched", || async { job.exists() }).await;
    let pid: u32 = std::fs::read_to_string(&job)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    until("the sampler to decide the job", || async {
        crate::runtime::process_resources::command_holdable_for_key(&run_id, pid).is_some()
    })
    .await;
    let handovers = service.hand_over().expect("the terminal is handed over");
    service.release_handover();
    // SAFETY: the positive PID of a job this test started; never a group.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    service.end_scope("room-1");
    let submissions = serde_json::to_value(&handovers[0].0.pty.submissions).unwrap();
    assert_eq!(submissions["default"], false, "{submissions}");
    assert_eq!(submissions["unreported"], false, "{submissions}");
    assert_eq!(submissions["jobs"][pid.to_string()], false, "{submissions}");
}

/// The PTY a master descriptor refers to, or `None` when the descriptor is not an open PTY master.
#[cfg(target_os = "linux")]
fn pty_number(fd: i32) -> Option<libc::c_uint> {
    let mut number: libc::c_uint = 0;
    (unsafe { libc::ioctl(fd, libc::TIOCGPTN, &mut number) } == 0).then_some(number)
}

/// The PTY a master descriptor refers to (its replica's device name; macOS has no `TIOCGPTN`),
/// or `None` when the descriptor is not an open PTY master.
#[cfg(target_os = "macos")]
fn pty_number(fd: i32) -> Option<std::ffi::CString> {
    let mut name = [0 as libc::c_char; 128];
    // SAFETY: TIOCPTYGNAME writes at most 128 bytes, NUL-terminated, into `name`.
    (unsafe { libc::ioctl(fd, libc::TIOCPTYGNAME as libc::c_ulong, name.as_mut_ptr()) } == 0)
        .then(|| unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }.to_owned())
}

#[tokio::test]
async fn a_hot_reload_owns_every_descriptor_it_names_while_the_kernel_stops() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let prepared = crate::hot_reload::PreparedForTests::with_terminals(&service);
    let named = prepared.inherited_fds();
    let ptys: Vec<_> = named.iter().map(|fd| pty_number(*fd)).collect();
    assert!(
        ptys.iter().all(Option::is_some),
        "{named:?} are not all PTY masters"
    );
    let mut distinct = named.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        named.len(),
        "{named:?} names a descriptor twice"
    );
    let shell = i32::try_from(prepared.terminal_pids()[0]).expect("shell pid fits in pid_t");
    // The kernel stops before `exec`: the terminal's owner drops its PTY.
    let owner = service.terminal_for_test(&id);
    drop(std::mem::take(&mut owner.lock_open().unwrap().pty));
    let after: Vec<_> = named.iter().map(|fd| pty_number(*fd)).collect();
    drop(prepared);
    if shell > 1 && unsafe { libc::waitpid(shell, std::ptr::null_mut(), libc::WNOHANG) } == 0 {
        // SAFETY: `waitpid(WNOHANG) == 0` proved `shell` is still our unreaped direct child.
        unsafe { libc::kill(shell, libc::SIGKILL) };
        unsafe { libc::waitpid(shell, std::ptr::null_mut(), 0) };
    }
    assert_eq!(
        after, ptys,
        "the swap names {named:?}, which closed or changed while the kernel stopped"
    );
}

/// The stopped kernel's state as `run_on_listener` leaves it: it owns the terminals.
struct StoppedKernel {
    _terminals: RoomTerminalService,
    dropped: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for StoppedKernel {
    fn drop(&mut self) {
        self.dropped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_hot_reload_keeps_the_stopped_kernel_and_its_terminals_until_exec() {
    use std::sync::atomic::Ordering::SeqCst;
    let root = TempDir::new();
    let service = service(root.path());
    open(&service, root.path());
    let prepared = crate::hot_reload::PreparedForTests::with_terminals(&service);
    let shell = i32::try_from(prepared.terminal_pids()[0]).expect("shell pid fits in pid_t");
    assert!(shell > 1, "the terminal has no shell");
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // The kernel's run returns before main's `finish` replaces the program.
    crate::hot_reload::keep_until_exec(Box::new(StoppedKernel {
        _terminals: service,
        dropped: Arc::clone(&dropped),
    }));
    let kept = !dropped.load(SeqCst);
    let mut status: libc::c_int = 0;
    let waited = unsafe { libc::waitpid(shell, &mut status, libc::WNOHANG) };
    let wait_err = (waited < 0).then(std::io::Error::last_os_error);
    let running = waited == 0;
    drop(prepared);
    let released = dropped.load(SeqCst);
    if running {
        // SAFETY: `waitpid(WNOHANG) == 0` proved `shell` is still our unreaped direct child.
        unsafe { libc::kill(shell, libc::SIGKILL) };
        unsafe { libc::waitpid(shell, std::ptr::null_mut(), 0) };
    }
    assert!(kept, "the stopped kernel was dropped before exec");
    assert!(
        running,
        "the handed-over terminal's shell (pid {shell}) ended before exec (waitpid={waited}, status={status}, err={wait_err:?})"
    );
    assert!(released, "the stopped kernel outlived the swap");
}

/// A command that records its pid, then sleeps as that same process.
const SLEEPER: &str = "sh -c 'echo $$ > {dir}/sleeper; exec sleep 120'";

#[tokio::test]
async fn a_background_job_stays_who_launched_it_when_the_other_submits_next() {
    // An agents background job stays the agents when a person submits before the shell launches it.
    assert!(
        who_owns_the_job_two_lines_launch(&agent("a"), &TerminalActor::User).await,
        "the person's later line took the agent's job"
    );
    // A persons background job stays the persons when an agent submits at the next prompt.
    assert!(
        !who_owns_the_job_two_lines_launch(&TerminalActor::User, &agent("a")).await,
        "the agent's later line took the person's job"
    );
}

#[tokio::test]
async fn a_command_belongs_to_whoever_pressed_enter_when_the_text_came_in_separately() {
    let a = agent("a");
    let line = SLEEPER.to_string();
    assert_eq!(
        who_owns(
            None,
            &[(&a, line.clone()), (&a, "\r".to_string())],
            &["sleeper"]
        )
        .await,
        [true],
        "an agent's Enter in a separate input did not submit the agent's command"
    );
    assert_eq!(
        who_owns(
            None,
            &[(&a, line), (&TerminalActor::User, "\r".to_string())],
            &["sleeper"]
        )
        .await,
        [false],
        "the person's Enter did not take the command it submitted"
    );
}

#[tokio::test]
async fn every_job_a_line_starts_including_a_background_pipeline_belongs_to_its_submitter() {
    {
        // Every job one line starts belongs to that lines submitter.
        let a = agent("a");
        let line = "sleep 120 & echo $! > '{dir}/one'; sleep 121 & echo $! > '{dir}/two'\r";
        let shells = TempDir::new();
        for shell in integrated_shells(shells.path()) {
            assert_eq!(
                who_owns(
                    shell.as_deref(),
                    &[
                        (&a, line.to_string()),
                        (&TerminalActor::User, "true\r".to_string())
                    ],
                    &["one", "two"]
                )
                .await,
                [true, true],
                "{shell:?}: the person's later line took a job the agent's line started"
            );
        }
    }
    {
        // A pipeline in the background belongs to its line in every member.
        let a = agent("a");
        let line = "sh -c 'echo $$ > {dir}/head; exec sleep 120' | sh -c 'echo $$ > {dir}/tail; exec sleep 121' &\r";
        let shells = TempDir::new();
        for shell in integrated_shells(shells.path()) {
            assert_eq!(
                who_owns(
                    shell.as_deref(),
                    &[
                        (&a, line.to_string()),
                        (&TerminalActor::User, "true\r".to_string())
                    ],
                    &["head", "tail"]
                )
                .await,
                [true, true],
                "{shell:?}: a member of the agent's background pipeline took the person's line"
            );
        }
    }
}

#[tokio::test]
async fn zsh_reports_its_jobs_without_a_word_at_the_prompt() {
    let root = TempDir::new();
    let service = service(root.path());
    // This case is about zsh itself: a host without zsh has nothing to report on.
    let Some(zsh) = integrated_shells(root.path()).into_iter().nth(1).flatten() else {
        return;
    };
    service.use_shell_for_test(&zsh);
    let id = open(&service, root.path()).terminal_id;
    type_as(
        &service,
        &id,
        &agent("a"),
        "sleep 5 & sleep 6 & sleep 7 | cat &\r",
    )
    .await;
    type_as(&service, &id, &TerminalActor::User, "echo DONE-$((2+2))\r").await;
    until("the prompt to return", || {
        screen_has(&service, &id, "DONE-4")
    })
    .await;
    let screen = service.snapshot("room-1", &id).unwrap().screen_text;
    for word in [
        "zsh:",
        "not found",
        "bad ",
        "no such",
        "jobstates",
        "parameter",
    ] {
        assert!(
            !screen.to_lowercase().contains(word),
            "the prompt shows `{word}`: {screen}"
        );
    }
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_running_command_is_decided_while_a_later_line_waits_behind_it() {
    let a = agent("a");
    let started = Instant::now();
    assert_eq!(
        who_owns(None, &[(&a, format!("{SLEEPER}\rtrue\r"))], &["sleeper"]).await,
        [true]
    );
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "the running command waited for the line queued behind it"
    );
}

#[tokio::test]
async fn an_agents_command_stays_the_agents_in_a_shell_that_reports_no_marks() {
    // Marks exist for bash and zsh; any other login shell (fish) reports none.
    let a = agent("a");
    let started = Instant::now();
    assert_eq!(
        who_owns(
            Some("/bin/dash"),
            &[(&a, format!("{SLEEPER}\r"))],
            &["sleeper"]
        )
        .await,
        [true],
        "an agent's command in a shell without marks fell back to the person's default"
    );
    assert!(started.elapsed() < Duration::from_secs(8));
}

/// Without marks, an agent's job and a person's next Enter, which lands once
/// the job runs and before the paused sampler first sees it.
async fn who_owns_a_job_in_a_shell_without_marks(first: &TerminalActor, second: &TerminalActor) {
    assert_eq!(
        who_owns(
            Some("/bin/dash"),
            &[
                (first, "sleep 120 & echo $! > '{dir}/job'\r".to_string()),
                (second, "{after job}true\r".to_string()),
            ],
            &["job"]
        )
        .await,
        [*first != TerminalActor::User],
        "the job went to the later submitter"
    );
}

#[tokio::test]
async fn a_jobs_owner_stays_who_started_it_in_a_shell_without_marks() {
    {
        // An agents job stays the agents when a person submits next in a shell without marks.
        who_owns_a_job_in_a_shell_without_marks(&agent("a"), &TerminalActor::User).await;
    }
    {
        // A persons job stays the persons when an agent submits next in a shell without marks.
        who_owns_a_job_in_a_shell_without_marks(&TerminalActor::User, &agent("a")).await;
    }
}

#[tokio::test]
async fn typeahead_keeps_its_owner_while_the_command_before_it_runs_past_the_window() {
    // The first command outlasts the ten seconds an unreported Enter is kept.
    let a = agent("a");
    let shells = TempDir::new();
    for shell in integrated_shells(shells.path()) {
        assert_eq!(
            who_owns(
                shell.as_deref(),
                &[(&a, format!("sleep 11\r{SLEEPER}\r"))],
                &["sleeper"]
            )
            .await,
            [true],
            "{shell:?}: the second command lost its submitter while the first ran"
        );
    }
}

#[tokio::test]
async fn a_program_the_user_started_refuses_agents() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    type_as(&service, &id, &TerminalActor::User, "cat\r").await;
    until("cat to run", || async {
        service.pump_once();
        service.list("room-1")[0].driver
            == RoomTerminalDriver::Busy {
                driven_by: TerminalActor::User,
            }
    })
    .await;
    let refused = type_as(&service, &id, &agent("a"), "x").await;
    assert_eq!(refused.refusal.as_deref(), Some("busy (driven by user)"));
    service.end_scope("room-1");
}

#[tokio::test]
async fn output_continues_from_an_offset_without_a_gap() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let first = service
        .read_output("room-1", &id, 0, Duration::from_secs(10))
        .await
        .unwrap();
    assert!(!first.gap && first.next_offset > 0);

    type_as(&service, &id, &TerminalActor::User, "echo MARK-$((2+2))\r").await;
    let mut offset = first.next_offset;
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("MARK-4\r\n") {
        let page = service
            .read_output("room-1", &id, offset, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(!page.gap);
        seen.extend(
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, page.data_base64)
                .unwrap(),
        );
        offset = page.next_offset;
    }
    let lost = service
        .read_output("room-1", &id, offset + 10_000, Duration::ZERO)
        .await
        .unwrap();
    assert!(lost.gap);
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_typed_key_is_echoed_without_waiting_for_a_slow_tick() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["cat".to_string()]),
        })
        .expect("terminal opens")
        .terminal_id;
    let mut offset = service
        .read_output("room-1", &id, 0, Duration::from_millis(500))
        .await
        .unwrap()
        .next_offset;
    let mut echo_ms = Vec::new();
    for round in 0..20u64 {
        // Land at every phase of the pump interval.
        tokio::time::sleep(Duration::from_millis(7 + (round * 13) % 97)).await;
        let typed = Instant::now();
        type_as(&service, &id, &TerminalActor::User, "k").await;
        let page = service
            .read_output("room-1", &id, offset, Duration::from_secs(2))
            .await
            .unwrap();
        assert!(page.next_offset > offset, "the echo arrives");
        offset = page.next_offset;
        echo_ms.push(typed.elapsed().as_millis());
    }
    echo_ms.sort_unstable();
    let median = echo_ms[echo_ms.len() / 2];
    assert!(
        median < 30,
        "typing waited for the 100 ms pump tick: echo times {echo_ms:?}"
    );
    service.end_scope("room-1");
}

#[tokio::test]
async fn shell_exit_ends_the_terminal_and_keeps_its_screen() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    type_as(
        &service,
        &id,
        &TerminalActor::User,
        "echo kept-line; exit 3\r",
    )
    .await;
    until("the shell to end", || async {
        service.pump_once();
        matches!(
            service.list("room-1")[0].status,
            RoomTerminalStatus::Ended { .. }
        )
    })
    .await;
    let summary = &service.list("room-1")[0];
    assert_eq!(
        summary.status,
        RoomTerminalStatus::Ended {
            outcome: RoomTerminalOutcome::ProgramExited {
                exit_code: Some(3),
                signal: None
            },
            description: "ended: exited with code 3".to_string()
        }
    );
    assert!(service
        .snapshot("room-1", &id)
        .unwrap()
        .screen_text
        .contains("kept-line"));
    assert!(service
        .input("room-1", &id, &TerminalActor::User, b"x")
        .await
        .is_err());
}

#[tokio::test]
async fn an_ended_terminal_keeps_no_session_to_sweep() {
    // Once the shell exits its PID, and with it the session id, is free for
    // reuse; archiving the agent hours later must not SIGKILL whichever
    // session leader holds that number by then.
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    type_as(&service, &id, &TerminalActor::User, "exit\r").await;
    until("the shell to end", || async {
        service.pump_once();
        matches!(
            service.list("room-1")[0].status,
            RoomTerminalStatus::Ended { .. }
        )
    })
    .await;
    assert!(
        service.lock().terminals[&id]
            .lock()
            .terminal
            .session_sweep
            .is_none(),
        "an ended terminal still holds the old shell's session for a later sweep"
    );
}

#[tokio::test]
async fn a_restart_ends_terminals_and_keeps_scrollback() {
    let root = TempDir::new();
    let first = service(root.path());
    let id = open(&first, root.path()).terminal_id;
    // Row 2181: compute the marker so the PTY's echo of the typed command cannot
    // satisfy `screen_has` or the persisted snapshot before `seq 1 80` has run.
    type_as(
        &first,
        &id,
        &TerminalActor::User,
        "seq 1 80; printf '%s-%s\\n' before restart\r",
    )
    .await;
    until("output", || async {
        screen_has(&first, &id, "before-restart").await
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    first.pump_once();

    until("periodic snapshot before simulated restart", || async {
        first.pump_once();
        std::fs::read(root.path().join("terminals").join(format!("{id}.json")))
            .ok()
            .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok())
            .is_some_and(|record| {
                record["screen_text"]
                    .as_str()
                    .is_some_and(|text| text.contains("before-restart"))
            })
    })
    .await;

    let second = service(root.path());
    let summary = &second.list("room-1")[0];
    assert_eq!(summary.terminal_id, id);
    assert_eq!(
        summary.status,
        RoomTerminalStatus::Ended {
            outcome: RoomTerminalOutcome::KernelRestarted,
            description: "ended: kernel restarted".to_string()
        }
    );
    let snapshot = second.snapshot("room-1", &id).unwrap();
    assert!(snapshot.screen_text.contains("before-restart"));
    assert!(
        snapshot.scrollback_text.contains("\n2\n"),
        "{}",
        snapshot.scrollback_text
    );
    assert!(second
        .input("room-1", &id, &TerminalActor::User, b"x")
        .await
        .is_err());
    first.end_scope("room-1");
}

#[tokio::test]
async fn closing_and_ending_a_room_stop_the_shell_processes() {
    let root = TempDir::new();
    let service = service(root.path());
    let a = open(&service, root.path()).terminal_id;
    let b = open(&service, root.path()).terminal_id;
    assert_eq!(
        service
            .list("room-1")
            .iter()
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>(),
        ["Terminal 1", "Terminal 2"]
    );
    service.close("room-1", &a, &TerminalActor::User).unwrap();
    assert_eq!(service.list("room-1").len(), 1);
    assert!(service.snapshot("room-1", &a).is_err());
    service.end_scope("room-1");
    assert!(service.list("room-1").is_empty());
    assert!(service.snapshot("room-1", &b).is_err());
    assert!(!root
        .path()
        .join("terminals")
        .join(format!("{b}.json"))
        .exists());
}

#[tokio::test]
async fn notifications_fire_for_text_waiting_and_finish() {
    let root = TempDir::new();
    let events = Arc::new(FakeEvents::default());
    let service = service_with_events(root.path(), events.clone());
    let id = open(&service, root.path()).terminal_id;
    until("the initial shell prompt", || async {
        service.pump_once();
        service.terminal_for_test(&id).lock().terminal.mark_tracking
    })
    .await;

    service
        .watch(
            "room-1",
            &id,
            owner("w-text", "agent-a"),
            vec![RoomTerminalWatch::OutputContains {
                text: "NEEDLE-7".into(),
            }],
            None,
        )
        .unwrap();
    service
        .watch(
            "room-1",
            &id,
            owner("w-wait", "agent-a"),
            vec![RoomTerminalWatch::WaitingForInput],
            None,
        )
        .unwrap();
    let sent = type_as(
        &service,
        &id,
        &agent("agent-a"),
        "echo NEEDLE-$((3+4)); cat\r",
    )
    .await;
    assert!(sent.accepted, "the command was refused: {sent:?}");
    until("text and waiting events", || async {
        service.pump_once();
        !events.fired("w-text").is_empty() && !events.fired("w-wait").is_empty()
    })
    .await;
    assert!(matches!(
        &events.fired("w-text")[0].kind,
        RoomTerminalEventKind::OutputMatched { text } if text == "NEEDLE-7"
    ));
    let waiting = &events.fired("w-wait")[0];
    assert_eq!(waiting.kind, RoomTerminalEventKind::WaitingForInput);
    assert_eq!(waiting.armed_by, "agent-a");

    // `cat` returns to the prompt: the shell reports the program's status.
    service
        .watch(
            "room-1",
            &id,
            owner("w-program", "agent-a"),
            vec![RoomTerminalWatch::Finished],
            None,
        )
        .unwrap();
    type_as(&service, &id, &agent("agent-a"), "\u{4}").await;
    until("the program's finish event", || async {
        service.pump_once();
        !events.fired("w-program").is_empty()
    })
    .await;
    assert_eq!(
        events.fired("w-program")[0].kind,
        RoomTerminalEventKind::Finished {
            exit_code: Some(0),
            signal: None
        }
    );

    // The shell itself ends: its exit code is known.
    service
        .watch(
            "room-1",
            &id,
            owner("w-shell", "agent-a"),
            vec![RoomTerminalWatch::Finished],
            None,
        )
        .unwrap();
    type_as(&service, &id, &agent("agent-a"), "exit 5\r").await;
    until("the shell's finish event", || async {
        service.pump_once();
        !events.fired("w-shell").is_empty()
    })
    .await;
    let done = events.fired("w-shell");
    assert_eq!(done.len(), 1);
    assert_eq!(
        done[0].kind,
        RoomTerminalEventKind::Finished {
            exit_code: Some(5),
            signal: None
        }
    );
    assert!(done[0].screen_text.contains("NEEDLE-7"));
}

#[tokio::test]
async fn a_blocking_wait_returns_when_the_program_finishes() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let sent = type_as(&service, &id, &agent("a"), "sleep 1; echo DONE-$((6*7))\r").await;
    assert!(sent.accepted);
    let offset = service.snapshot("room-1", &id).unwrap().output_offset;
    let pump = service.clone();
    let pumping = tokio::spawn(async move {
        loop {
            pump.pump_once();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let waited = service
        .wait(
            "room-1",
            &id,
            "a",
            vec![RoomTerminalWatch::Finished],
            Some(offset),
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    assert!(matches!(
        waited.fired,
        Some(RoomTerminalEventKind::Finished { .. })
    ));
    assert!(
        waited.screen_text.contains("DONE-42"),
        "{}",
        waited.screen_text
    );
    pumping.abort();
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_wait_that_times_out_loses_nothing() {
    let root = TempDir::new();
    let events = Arc::new(FakeEvents::default());
    let service = service_with_events(root.path(), events.clone());
    let id = open(&service, root.path()).terminal_id;
    let sent = type_as(&service, &id, &agent("a"), "sleep 4\r").await;
    assert!(sent.accepted, "input refused: {:?}", sent.refusal);
    until("sleep in the foreground", || async {
        service.pump_once();
        service.list("room-1")[0].driver
            == RoomTerminalDriver::Busy {
                driven_by: agent("a"),
            }
    })
    .await;
    let offset = service.snapshot("room-1", &id).unwrap().output_offset;
    let waited = service
        .wait(
            "room-1",
            &id,
            "a",
            vec![RoomTerminalWatch::Finished],
            Some(offset),
            Duration::from_millis(300),
        )
        .await
        .unwrap();
    assert_eq!(waited.fired, None);

    service
        .watch(
            "room-1",
            &id,
            owner("later", "a"),
            vec![RoomTerminalWatch::Finished],
            Some(offset),
        )
        .unwrap();
    until("the notification armed after the timeout", || async {
        service.pump_once();
        !events.fired("later").is_empty()
    })
    .await;
    assert!(events.fired("wait:1").is_empty());
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_condition_that_held_before_arming_fires_at_once() {
    let root = TempDir::new();
    let events = Arc::new(FakeEvents::default());
    let service = service_with_events(root.path(), events.clone());
    let id = open(&service, root.path()).terminal_id;
    let offset = service.snapshot("room-1", &id).unwrap().output_offset;
    type_as(&service, &id, &agent("a"), "echo EARLY-$((1+1))\r").await;
    until("the output", || async {
        screen_has(&service, &id, "EARLY-2").await
    })
    .await;
    let waited = service
        .wait(
            "room-1",
            &id,
            "a",
            vec![RoomTerminalWatch::OutputContains {
                text: "EARLY-2".into(),
            }],
            Some(offset),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert!(matches!(
        waited.fired,
        Some(RoomTerminalEventKind::OutputMatched { .. })
    ));
    service.end_scope("room-1");
}

#[tokio::test]
async fn once_the_user_used_a_tab_only_the_user_can_close_it() {
    let root = TempDir::new();
    let service = service(root.path());
    let spec = |opened_by| OpenRoomTerminal {
        stdin: None,
        project_environment: Default::default(),
        scope: TerminalScope::room("room-1"),
        working_directory: root.path().to_path_buf(),
        cols: 80,
        rows: 24,
        title: None,
        opened_by,
        command: None,
    };
    let id = service.open(spec(agent("a"))).unwrap().terminal_id;
    assert!(!service.list("room-1")[0].user_interacted);
    type_as(&service, &id, &agent("a"), "echo hi\r").await;
    type_as(&service, &id, &TerminalActor::User, "echo mine\r").await;
    assert!(service.list("room-1")[0].user_interacted);

    let refused = service.close("room-1", &id, &agent("a")).unwrap_err();
    assert!(
        refused.to_string().contains("only the user can close it"),
        "{refused}"
    );
    assert_eq!(service.list("room-1").len(), 1);
    service.close("room-1", &id, &TerminalActor::User).unwrap();
    assert!(service.list("room-1").is_empty());

    let resized = service.open(spec(agent("a"))).unwrap().terminal_id;
    // A viewing client sizes the terminal to its window; that is not use of the terminal.
    service.resize("room-1", &resized, 90, 30).unwrap();
    assert!(!service.list("room-1")[0].user_interacted);
    service.close("room-1", &resized, &agent("b")).unwrap();
    let untouched = service.open(spec(agent("a"))).unwrap().terminal_id;
    service.close("room-1", &untouched, &agent("b")).unwrap();
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_terminal_opened_with_a_command_belongs_to_its_opener() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 80,
            rows: 24,
            title: Some("build".to_string()),
            opened_by: agent("a"),
            command: Some(vec![
                "sh".into(),
                "-c".into(),
                "echo BUILT; sleep 30".into(),
            ]),
        })
        .unwrap()
        .terminal_id;
    until("the command output", || async {
        screen_has(&service, &id, "BUILT").await
    })
    .await;
    let summary = &service.list("room-1")[0];
    assert_eq!(summary.title, "build");
    assert_eq!(
        summary.driver,
        RoomTerminalDriver::Busy {
            driven_by: agent("a")
        }
    );
    assert!(!type_as(&service, &id, &agent("b"), "x").await.accepted);
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_graceful_shutdown_keeps_output_newer_than_the_last_save() {
    let root = TempDir::new();
    let first = service(root.path());
    let id = open(&first, root.path()).terminal_id;
    type_as(
        &first,
        &id,
        &TerminalActor::User,
        "echo LAST-WORDS-$((8*8))\r",
    )
    .await;
    until("output", || async {
        screen_has(&first, &id, "LAST-WORDS-64").await
    })
    .await;
    first.shutdown();

    let second = service(root.path());
    let snapshot = second.snapshot("room-1", &id).unwrap();
    assert!(snapshot.screen_text.contains("LAST-WORDS-64"));
    assert_eq!(
        snapshot.terminal.status,
        RoomTerminalStatus::Ended {
            outcome: RoomTerminalOutcome::KernelRestarted,
            description: "ended: kernel restarted".to_string()
        }
    );
    first.end_scope("room-1");
}

#[tokio::test]
async fn a_graceful_shutdown_stops_disowned_jobs_and_preserves_the_terminal() {
    let root = TempDir::new();
    let first = service(root.path());
    let id = open(&first, root.path()).terminal_id;
    let background = root.path().join("shutdown-job.pid");
    type_as(
        &first,
        &id,
        &TerminalActor::User,
        &format!(
            "nohup sleep 8884 >/dev/null 2>&1 & echo $! > '{}'; disown; echo SHUTDOWN-SCREEN\r",
            background.display()
        ),
    )
    .await;
    until("the disowned job and its output", || async {
        job_running(&background) && screen_has(&first, &id, "SHUTDOWN-SCREEN").await
    })
    .await;
    let shell_pid = first
        .terminal_for_test(&id)
        .lock()
        .terminal
        .shell_pid
        .unwrap();
    let shell = root.path().join("shell.pid");
    std::fs::write(&shell, shell_pid.to_string()).unwrap();
    first.shutdown();
    let deadline = Instant::now() + Duration::from_secs(5);
    let stopped = loop {
        if !job_running(&background) && !job_running(&shell) {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let second = service(root.path());
    let recovered = second.snapshot("room-1", &id);
    // Always clean up, including on the unfixed implementation.
    first.end_scope("room-1");
    assert!(
        stopped,
        "shutdown left the shell or its disowned job running"
    );
    let snapshot = recovered.unwrap();
    assert!(snapshot.screen_text.contains("SHUTDOWN-SCREEN"));
    assert!(matches!(
        snapshot.terminal.status,
        RoomTerminalStatus::Ended {
            outcome: RoomTerminalOutcome::KernelRestarted,
            ..
        }
    ));
}

fn job_running(pid_file: &Path) -> bool {
    let Some(pid) = std::fs::read_to_string(pid_file)
        .ok()
        .and_then(|pid| pid.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 1)
    else {
        return false;
    };
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .ok()
        .is_some_and(|output| {
            let status = String::from_utf8_lossy(&output.stdout);
            !status.trim().is_empty() && !status.trim().starts_with('Z')
        })
}

#[tokio::test]
async fn closing_a_terminal_also_stops_background_jobs() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let background = root.path().join("background.pid");
    let foreground = root.path().join("foreground.pid");
    type_as(&service, &id, &TerminalActor::User, &format!(
        "nohup sleep 8881 >/dev/null 2>&1 & echo $! > '{}'; disown; sh -c 'echo $$ > \"{}\"; exec sleep 8882'\r",
        background.display(), foreground.display(),
    )).await;
    until("both jobs", || async {
        job_running(&background) && job_running(&foreground)
    })
    .await;
    service.close("room-1", &id, &TerminalActor::User).unwrap();
    until("both jobs to stop", || async {
        !job_running(&background) && !job_running(&foreground)
    })
    .await;
}

#[tokio::test]
async fn a_shell_that_exits_leaves_no_background_jobs() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let background = root.path().join("background.pid");
    type_as(
        &service,
        &id,
        &TerminalActor::User,
        &format!(
            "nohup sleep 8883 >/dev/null 2>&1 & echo $! > '{}'; disown; exit\r",
            background.display()
        ),
    )
    .await;
    until("the shell to end", || async {
        service.pump_once();
        matches!(
            service.list("room-1")[0].status,
            RoomTerminalStatus::Ended { .. }
        )
    })
    .await;
    assert!(background.is_file());
    until("the background job to stop", || async {
        !job_running(&background)
    })
    .await;
}

#[tokio::test]
async fn a_job_that_left_the_session_outlives_its_command() {
    let root = TempDir::new();
    let service = service(root.path());
    let detached = root.path().join("detached.pid");
    let attached = root.path().join("attached.pid");
    // The pause lets the resource watch observe both jobs before the command ends.
    let script = format!(
        "{} </dev/null >/dev/null 2>&1 & \
         sh -c 'echo $$ > \"{}\"; exec sleep 8886' </dev/null >/dev/null 2>&1 & sleep 1",
        crate::test_support::session_job(&format!("'{}'", detached.display()), 8885),
        attached.display(),
    );
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/sh".into(), "-c".into(), script]),
        })
        .expect("terminal opens")
        .terminal_id;
    until("the command to end", || async {
        service.pump_once();
        matches!(
            service.list("room-1")[0].status,
            RoomTerminalStatus::Ended { .. }
        )
    })
    .await;
    until("the job still in the session to stop", || async {
        !job_running(&attached)
    })
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let running = job_running(&detached);
    let pid = std::fs::read_to_string(&detached)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 1)
        .expect("the detached job started");
    // SAFETY: the positive PID of the job this test started; never a group.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    assert!(
        running,
        "a job that left the terminal's session ended with it"
    );
    service.close("room-1", &id, &TerminalActor::User).unwrap();
}

#[tokio::test]
async fn a_command_ends_while_its_background_child_holds_the_terminal_output() {
    let root = TempDir::new();
    let service = service(root.path());
    let child = root.path().join("child.pid");
    // The child keeps the command's stdout and stderr: the PTY stays open.
    let script = format!(
        "sh -c 'echo $$ > \"{}\"; exec sleep 8899' &",
        child.display()
    );
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/sh".into(), "-c".into(), script]),
        })
        .expect("terminal opens")
        .terminal_id;
    until("the command to end", || async {
        service.pump_once();
        matches!(
            service.list("room-1")[0].status,
            RoomTerminalStatus::Ended {
                outcome: RoomTerminalOutcome::ProgramExited {
                    exit_code: Some(0),
                    ..
                },
                ..
            }
        )
    })
    .await;
    until("the background child to stop", || async {
        !job_running(&child)
    })
    .await;
    service.close("room-1", &id, &TerminalActor::User).ok();
}

#[tokio::test]
async fn a_job_detaching_as_its_command_returns_keeps_running() {
    let root = TempDir::new();
    let service = service(root.path());
    let detached = root.path().join("late.pid");
    // The command returns at once: the job is still detaching when it ends.
    let script = format!(
        "nohup {} </dev/null >/dev/null 2>&1 &",
        crate::test_support::detached_job(&format!("'{}'", detached.display()), 8887),
    );
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/sh".into(), "-c".into(), script]),
        })
        .expect("terminal opens")
        .terminal_id;
    until("the command to end", || async {
        service.pump_once();
        matches!(
            service.list("room-1")[0].status,
            RoomTerminalStatus::Ended { .. }
        )
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let running = job_running(&detached);
    if let Some(pid) = std::fs::read_to_string(&detached)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 1)
    {
        // SAFETY: the positive PID of the job this test started; never a group.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    assert!(
        running,
        "a job detaching as its command returned was killed"
    );
    service.close("room-1", &id, &TerminalActor::User).unwrap();
}

#[tokio::test]
async fn a_detached_job_stays_listed_counted_and_stoppable_under_its_terminal() {
    let root = TempDir::new();
    let service = service(root.path());
    let detached = root.path().join("owned.pid");
    let script = format!(
        "nohup {} </dev/null >/dev/null 2>&1 &",
        crate::test_support::detached_job(&format!("'{}'", detached.display()), 8893),
    );
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/sh".into(), "-c".into(), script]),
        })
        .expect("terminal opens")
        .terminal_id;
    until("the command to end", || async {
        service.pump_once();
        matches!(
            service.list("room-1")[0].status,
            RoomTerminalStatus::Ended { .. }
        )
    })
    .await;
    // The Room's process list (Health) reads the same projection.
    let providers = crate::provider::ProviderProcessServiceStore::new(
        crate::provider::ProviderProcessService::new(),
    );
    let owner = crate::runtime::process_resources::SessionProcessOwner::Terminal(id.clone());
    let listed = || {
        let pid = std::fs::read_to_string(&detached)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok());
        crate::runtime::process_resources::for_session("room-1", &providers, &service)
            .into_iter()
            .find(|row| Some(row.process.pid) == pid && row.owner == owner)
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while listed().is_none() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let Some(row) = listed() else {
        if let Some(pid) = std::fs::read_to_string(&detached)
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok())
            .filter(|pid| *pid > 1)
        {
            // SAFETY: the positive PID of the job this test started; never a group.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        panic!("the detached job is not listed under its terminal");
    };
    assert!(
        row.process.resident_set_bytes > 0,
        "the job's memory is not counted"
    );
    let key = crate::runtime::process_resources::keys_for_session("room-1", &providers, &service)
        .into_iter()
        .find(|(current, _)| *current == owner)
        .map(|(_, key)| key)
        .expect("the owner keeps a stop handle");
    let stopped =
        crate::runtime::process_resources::stop_for_key(&key, Some(row.process.process_id.clone()));
    let running = job_running(&detached);
    // SAFETY: the positive PID of the job this test started; never a group.
    unsafe { libc::kill(row.process.pid as i32, libc::SIGKILL) };
    assert!(stopped.is_ok(), "stop from the list failed: {stopped:?}");
    assert!(!running, "the stopped job still runs");
    service.close("room-1", &id, &TerminalActor::User).unwrap();
}

#[tokio::test]
async fn a_detached_job_ends_with_its_room() {
    let root = TempDir::new();
    let service = service(root.path());
    let detached = root.path().join("room.pid");
    let script = format!(
        "nohup {} </dev/null >/dev/null 2>&1 &",
        crate::test_support::detached_job(&format!("'{}'", detached.display()), 8894),
    );
    service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-2"),
            working_directory: root.path().to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/sh".into(), "-c".into(), script]),
        })
        .expect("terminal opens");
    until("the command to end", || async {
        service.pump_once();
        matches!(
            service.list("room-2")[0].status,
            RoomTerminalStatus::Ended { .. }
        )
    })
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let started = job_running(&detached);
    service.end_scope("room-2");
    let running = job_running(&detached);
    if let Some(pid) = std::fs::read_to_string(&detached)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 1)
    {
        // SAFETY: the positive PID of the job this test started; never a group.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    assert!(started, "the detached job did not start");
    assert!(!running, "a detached job outlived its Room");
}

/// A command that starts a detached job and exits: the pump releases the job to the
/// process-resources registry and the terminal ends with nothing running in it.
async fn open_ended_terminal_with_detached_job(
    service: &RoomTerminalService,
    scope: TerminalScope,
    root: &Path,
    pid_file: &Path,
    seconds: u32,
) -> String {
    let script = format!(
        "nohup {} </dev/null >/dev/null 2>&1 &",
        crate::test_support::detached_job(&format!("'{}'", pid_file.display()), seconds),
    );
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: scope.clone(),
            working_directory: root.to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/sh".into(), "-c".into(), script]),
        })
        .expect("terminal opens")
        .terminal_id;
    until("the command to end", || async {
        service.pump_once();
        matches!(
            service.list(scope.clone())[0].status,
            RoomTerminalStatus::Ended { .. }
        )
    })
    .await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !job_running(pid_file) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    id
}

fn kill_job(pid_file: &Path) {
    if let Some(pid) = std::fs::read_to_string(pid_file)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 1)
    {
        // SAFETY: the positive PID of the job this test started; never a group.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

#[tokio::test]
async fn closing_an_ended_kernel_terminal_ends_the_job_it_left_running() {
    let root = TempDir::new();
    let service = service(root.path());
    let detached = root.path().join("kernel-close.pid");
    let id = open_ended_terminal_with_detached_job(
        &service,
        TerminalScope::Kernel,
        root.path(),
        &detached,
        8895,
    )
    .await;
    let started = job_running(&detached);
    service
        .close(TerminalScope::Kernel, &id, &TerminalActor::User)
        .unwrap();
    let running = job_running(&detached);
    kill_job(&detached);
    assert!(started, "the detached job did not start");
    assert!(
        !running,
        "a detached job outlived its closed kernel terminal"
    );
}

#[tokio::test]
async fn closing_an_ended_room_terminal_ends_the_job_it_left_running() {
    let root = TempDir::new();
    let service = service(root.path());
    let detached = root.path().join("room-close.pid");
    let id = open_ended_terminal_with_detached_job(
        &service,
        TerminalScope::room("room-3"),
        root.path(),
        &detached,
        8896,
    )
    .await;
    let started = job_running(&detached);
    service.close("room-3", &id, &TerminalActor::User).unwrap();
    let running = job_running(&detached);
    kill_job(&detached);
    assert!(started, "the detached job did not start");
    assert!(!running, "a detached job outlived its closed Room terminal");
}

#[test]
fn a_command_argument_over_the_limit_is_refused_with_that_limit() {
    let root = TempDir::new();
    let service = service(root.path());
    let error = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/sh".into(), "-c".into(), "x".repeat(4097)]),
        })
        .expect_err("a 4097-byte argument is refused");
    let message = error.to_string();
    assert!(message.contains("each at most 4096 bytes"), "{message}");
    assert!(
        message.contains("stdin") && message.contains("64 KiB") && message.contains("stdin file"),
        "the refusal names both ways to pass a long script: {message}"
    );
}

fn open_with_stdin(
    service: &RoomTerminalService,
    directory: &Path,
    command: &[&str],
    stdin: Option<ProgramInput>,
) -> Result<RoomTerminalSummary, crate::error::DaemonError> {
    service.open(OpenRoomTerminal {
        stdin,
        project_environment: Default::default(),
        scope: TerminalScope::room("room-1"),
        working_directory: directory.to_path_buf(),
        cols: 200,
        rows: 50,
        title: None,
        opened_by: TerminalActor::User,
        command: Some(command.iter().map(|part| part.to_string()).collect()),
    })
}

fn inline(bytes: &[u8]) -> Option<ProgramInput> {
    use base64::Engine as _;
    Some(ProgramInput::Inline {
        data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

async fn ended_with_code(service: &RoomTerminalService, code: u32) {
    until("the command to end", || async {
        service.pump_once();
        matches!(
            &service.list("room-1")[0].status,
            RoomTerminalStatus::Ended { outcome: RoomTerminalOutcome::ProgramExited { exit_code: Some(found), .. }, .. } if *found == code
        )
    })
    .await;
}

#[tokio::test]
async fn a_program_reads_a_64_kib_script_from_its_stdin_and_the_copy_is_removed() {
    let root = TempDir::new();
    let service = service(root.path());
    let tail = b"echo script-ran-$((6*7)); exit 7\n";
    let line = b"# padding that keeps this script long enough to exceed an argument\n";
    let mut script = Vec::new();
    while script.len() + line.len() + tail.len() <= 64 * 1024 {
        script.extend_from_slice(line);
    }
    script.extend_from_slice(tail);
    assert!(script.len() > 64 * 1024 - line.len() - tail.len());
    assert!(script.len() <= 64 * 1024);
    let opened = open_with_stdin(&service, root.path(), &["sh", "-s"], inline(&script)).unwrap();
    ended_with_code(&service, 7).await;
    assert!(
        screen_has(&service, &opened.terminal_id, "script-ran-42").await,
        "the script did not run"
    );
    assert!(
        !Path::new(&format!("/tmp/chariox-stdin-{}", opened.terminal_id)).exists(),
        "the staged copy of the input stayed behind"
    );
}

#[tokio::test]
async fn a_program_reads_a_file_on_the_kernel_as_its_stdin_and_the_file_stays() {
    let root = TempDir::new();
    let service = service(root.path());
    std::fs::write(root.path().join("input.txt"), b"from-a-file\n").unwrap();
    let file = ProgramInput::File {
        path: "input.txt".to_string(),
    };
    let opened = open_with_stdin(&service, root.path(), &["cat"], Some(file)).unwrap();
    ended_with_code(&service, 0).await;
    assert!(screen_has(&service, &opened.terminal_id, "from-a-file").await);
    assert!(root.path().join("input.txt").exists());
}

#[test]
fn stdin_over_64_kib_or_without_a_program_or_a_missing_file_is_refused_with_the_way_on() {
    let root = TempDir::new();
    let service = service(root.path());
    let too_big = open_with_stdin(
        &service,
        root.path(),
        &["sh", "-s"],
        inline(&vec![b'x'; 64 * 1024 + 1]),
    )
    .expect_err("over the limit");
    let message = too_big.to_string();
    assert!(
        message.contains("64 KiB") && message.contains("files put"),
        "{message}"
    );
    let missing = open_with_stdin(
        &service,
        root.path(),
        &["sh", "-s"],
        Some(ProgramInput::File {
            path: "nope.sh".into(),
        }),
    )
    .expect_err("a file that is not there");
    assert!(missing.to_string().contains("nope.sh"), "{missing}");
    let shell_with_input = service
        .open(OpenRoomTerminal {
            stdin: inline(b"x"),
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: None,
        })
        .expect_err("input needs a program");
    assert!(
        shell_with_input.to_string().contains("command"),
        "{shell_with_input}"
    );
    assert!(service.list("room-1").is_empty());
}

#[test]
fn the_shell_keeps_the_users_ssh_agent_but_not_kernel_tokens() {
    let _environment = crate::env_lock::lock();
    std::env::set_var("SSH_AUTH_SOCK", "users-ssh-agent");
    std::env::set_var("CHARIOX_RELAY_TOKEN", "kernel-private-token");
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = TempDir::new();
            let service = service(root.path());
            let id = open(&service, root.path()).terminal_id;
            type_as(
                &service,
                &id,
                &TerminalActor::User,
                "echo AGENT=$SSH_AUTH_SOCK TOKEN=${CHARIOX_RELAY_TOKEN:-none}\r",
            )
            .await;
            until("the environment", || async {
                screen_has(&service, &id, "AGENT=users-ssh-agent TOKEN=none").await
            })
            .await;
            service.end_scope("room-1");
        });
    std::env::remove_var("SSH_AUTH_SOCK");
    std::env::remove_var("CHARIOX_RELAY_TOKEN");
}

// A Room terminal is the person's own shell: a kernel that crashes must not end what runs in
// it, so it never carries the pid a restarted kernel uses to find a dead kernel's provider tools.
#[test]
fn the_shell_does_not_name_a_kernel_as_its_provider_owner() {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = TempDir::new();
            let service = service(root.path());
            let id = open(&service, root.path()).terminal_id;
            type_as(
                &service,
                &id,
                &TerminalActor::User,
                "echo OWNER=${CHARIOX_PROVIDER_OWNER_INSTANCE:-none}\r",
            )
            .await;
            until("the environment", || async {
                screen_has(&service, &id, "OWNER=none").await
            })
            .await;
            service.end_scope(TerminalScope::room("room-1"));
        });
}

/// Types `line` and waits for the shell to report it finished, without any
/// sleep in the command: the finish must not depend on sampling.
async fn finish_of(
    service: &RoomTerminalService,
    id: &str,
    line: &str,
) -> Option<RoomTerminalEventKind> {
    let offset = service.snapshot("room-1", id).unwrap().output_offset;
    assert!(type_as(service, id, &agent("a"), line).await.accepted);
    service
        .wait(
            "room-1",
            id,
            "a",
            vec![RoomTerminalWatch::Finished],
            Some(offset),
            Duration::from_secs(10),
        )
        .await
        .unwrap()
        .fired
}

#[tokio::test]
async fn typed_commands_report_finish_and_exit_code_even_when_instant() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let pump = service.clone();
    let pumping = tokio::spawn(async move {
        loop {
            pump.pump_once();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    for (line, expected) in [
        ("echo builtin-done\r", 0),
        ("false\r", 1),
        ("/usr/bin/env true\r", 0),
        ("(exit 7)\r", 7),
        ("(:)&\r", 0),
    ] {
        assert_eq!(
            finish_of(&service, &id, line).await,
            Some(RoomTerminalEventKind::Finished {
                exit_code: Some(expected),
                signal: None
            }),
            "{line}"
        );
    }
    // A background subshell must not report a late start after the prompt.
    tokio::time::sleep(Duration::from_millis(100)).await;
    service.pump_once();
    assert_eq!(service.list("room-1")[0].driver, RoomTerminalDriver::Free);
    pumping.abort();
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_finished_wait_belongs_to_the_command_that_was_submitted() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let pump = service.clone();
    let pumping = tokio::spawn(async move {
        loop {
            pump.pump_once();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    // The agent reads its offset at the prompt; before its line is typed the
    // user runs a command that ends after that offset.
    let offset = service.snapshot("room-1", &id).unwrap().output_offset;
    assert!(
        type_as(&service, &id, &TerminalActor::User, "(exit 1)\r")
            .await
            .accepted
    );
    // The agent may only type once the user's command is over; on a slow
    // machine it can still be running when the next line is typed.
    until("the user's command to end", || async {
        let terminal_owner = service.terminal_for_test(&id);
        let state = terminal_owner.lock();
        let terminal = &state.terminal;
        terminal.commands_started == 1 && !terminal.command_in_flight
    })
    .await;
    assert!(
        type_as(&service, &id, &agent("a"), "(exit 5)\r")
            .await
            .accepted
    );
    let fired = service
        .wait(
            "room-1",
            &id,
            "a",
            vec![RoomTerminalWatch::Finished],
            Some(offset),
            Duration::from_secs(10),
        )
        .await
        .unwrap()
        .fired;
    assert_eq!(
        fired,
        Some(RoomTerminalEventKind::Finished {
            exit_code: Some(5),
            signal: None
        })
    );
    pumping.abort();
    service.end_scope("room-1");
}

#[tokio::test]
async fn an_agent_is_admitted_after_a_finish_the_shell_already_reported() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    until("the first prompt", || async {
        service.terminal_for_test(&id).lock().terminal.mark_tracking
    })
    .await;
    let release = root.path().join("release");
    let ended = root.path().join("ended");
    let line = format!(
        "sh -c 'until [ -e {} ]; do sleep 0.01; done; touch {}; exit 1'\r",
        release.display(),
        ended.display()
    );
    assert!(
        type_as(&service, &id, &TerminalActor::User, &line)
            .await
            .accepted
    );
    until("the user's command to run", || async {
        service
            .terminal_for_test(&id)
            .lock()
            .terminal
            .command_in_flight
    })
    .await;
    // This test runs on one thread and does not yield from here on, so the
    // pump cannot read the shell's report that the command is over.
    std::fs::write(&release, "").unwrap();
    wait_blocking("the command to end", || ended.exists());
    // The shell reports the end right after the command exits.
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        service
            .terminal_for_test(&id)
            .lock()
            .terminal
            .command_in_flight,
        "the pump has not read the finish report yet"
    );
    assert!(
        type_as(&service, &id, &agent("a"), "(exit 5)\r")
            .await
            .accepted
    );
    service.end_scope("room-1");
}

fn wait_blocking(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn finished_with(code: u32) -> Option<RoomTerminalEventKind> {
    Some(RoomTerminalEventKind::Finished {
        exit_code: Some(code),
        signal: None,
    })
}

async fn wait_finished_after(
    service: &RoomTerminalService,
    id: &str,
    offset: u64,
) -> Option<RoomTerminalEventKind> {
    service
        .wait(
            "room-1",
            id,
            "a",
            vec![RoomTerminalWatch::Finished],
            Some(offset),
            Duration::from_secs(10),
        )
        .await
        .unwrap()
        .fired
}

fn pump_in_background(service: &RoomTerminalService) -> tokio::task::JoinHandle<()> {
    let pump = service.clone();
    tokio::spawn(async move {
        loop {
            pump.pump_once();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
}

#[tokio::test]
async fn a_second_send_by_the_same_agent_waits_for_its_own_command() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let pumping = pump_in_background(&service);
    assert!(
        type_as(&service, &id, &agent("a"), "(sleep 1; exit 3)\r")
            .await
            .accepted
    );
    until("the first command to run", || async {
        service
            .terminal_for_test(&id)
            .lock()
            .terminal
            .command_in_flight
    })
    .await;
    // The second line waits in the terminal's input until the first command
    // returns to the prompt.
    let offset = service.snapshot("room-1", &id).unwrap().output_offset;
    assert!(
        type_as(&service, &id, &agent("a"), "(exit 5)\r")
            .await
            .accepted
    );
    assert_eq!(
        wait_finished_after(&service, &id, offset).await,
        finished_with(5)
    );
    pumping.abort();
    service.end_scope("room-1");
}

#[tokio::test]
async fn two_sends_before_the_next_pump_wait_for_their_own_commands() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    assert!(
        type_as(&service, &id, &agent("a"), "(sleep 1; exit 3)\r")
            .await
            .accepted
    );
    let second = service.snapshot("room-1", &id).unwrap().output_offset;
    assert!(
        type_as(&service, &id, &agent("a"), "(exit 5)\r")
            .await
            .accepted
    );
    let pumping = pump_in_background(&service);
    assert_eq!(
        wait_finished_after(&service, &id, second).await,
        finished_with(5)
    );
    pumping.abort();
    service.end_scope("room-1");
}

#[tokio::test]
async fn input_a_running_command_reads_does_not_hide_its_finish() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let pumping = pump_in_background(&service);
    assert!(
        type_as(
            &service,
            &id,
            &agent("a"),
            "read -r answer; exit_code=4; (exit $exit_code)\r"
        )
        .await
        .accepted
    );
    until("the command to run", || async {
        service
            .terminal_for_test(&id)
            .lock()
            .terminal
            .command_in_flight
    })
    .await;
    let offset = service.snapshot("room-1", &id).unwrap().output_offset;
    // The running command takes this line, so no other command follows it.
    assert!(
        type_as(&service, &id, &agent("a"), "answer\r")
            .await
            .accepted
    );
    assert_eq!(
        wait_finished_after(&service, &id, offset).await,
        finished_with(4)
    );
    pumping.abort();
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_shell_started_inside_the_terminal_does_not_repeat_the_marks() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let pump = service.clone();
    let pumping = tokio::spawn(async move {
        loop {
            pump.pump_once();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    // Input typed while the shell is still starting is refused as busy (or lands
    // before the marks are on). Wait for the first prompt.
    until("the shell's first prompt", || async {
        service.pump_once();
        let terminal_owner = service.terminal_for_test(&id);
        let state = terminal_owner.lock();
        state.terminal.mark_tracking && !state.terminal.command_in_flight
    })
    .await;
    // The nested shell prints no marks of its own, so the outer command is
    // reported finished only when the nested shell exits.
    let fired = finish_of(&service, &id, "bash -c 'echo $PROMPT_COMMAND-[$PS0]'\r").await;
    assert!(matches!(
        fired,
        Some(RoomTerminalEventKind::Finished {
            exit_code: Some(0),
            ..
        })
    ));
    let screen = service.snapshot("room-1", &id).unwrap().screen_text;
    assert!(screen.contains("-[]"), "{screen}");
    pumping.abort();
    service.end_scope("room-1");
}

#[tokio::test]
async fn builtin_read_keeps_its_driver_until_the_command_finishes() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    for driver in [agent("a"), TerminalActor::User] {
        assert!(
            type_as(&service, &id, &driver, "read -r answer\r")
                .await
                .accepted
        );
        until("the shell command start", || async {
            service.pump_once();
            service
                .terminal_for_test(&id)
                .lock()
                .terminal
                .command_in_flight
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let still_waiting = service
            .wait(
                "room-1",
                &id,
                "b",
                vec![RoomTerminalWatch::Finished],
                None,
                Duration::from_millis(150),
            )
            .await
            .unwrap();
        assert!(
            still_waiting.fired.is_none(),
            "builtin read finished before receiving input"
        );
        assert_eq!(still_waiting.terminal.status, RoomTerminalStatus::Running);
        let refused = type_as(&service, &id, &agent("b"), "intruder\r").await;
        let owned = service.list("room-1")[0].driver.clone();
        // Clean up even on the RED path so a failed assertion leaves no PTY.
        assert!(
            type_as(&service, &id, &TerminalActor::User, "owner-answer\r")
                .await
                .accepted
        );
        until("read to finish", || async {
            service.pump_once();
            !service
                .terminal_for_test(&id)
                .lock()
                .terminal
                .command_in_flight
        })
        .await;
        if refused.accepted {
            service.end_scope("room-1");
        }
        assert!(!refused.accepted, "another agent answered the builtin read");
        assert_eq!(
            owned,
            RoomTerminalDriver::Busy {
                driven_by: driver.clone()
            }
        );
        assert!(
            type_as(&service, &id, &driver, "read -r another\r")
                .await
                .accepted
        );
        until("another read to start", || async {
            service.pump_once();
            service
                .terminal_for_test(&id)
                .lock()
                .terminal
                .command_in_flight
        })
        .await;
        assert!(
            type_as(&service, &id, &driver, "driver-answer\r")
                .await
                .accepted
        );
        until("the driver's read to finish", || async {
            service.pump_once();
            !service
                .terminal_for_test(&id)
                .lock()
                .terminal
                .command_in_flight
        })
        .await;
    }
    service.end_scope("room-1");
}

#[tokio::test]
async fn an_output_marker_survives_a_large_burst_in_one_pump_batch() {
    let root = TempDir::new();
    let service = service(root.path());
    // Apply bytes directly so the test is independent of PTY reader chunking.
    let id = open(&service, root.path()).terminal_id;
    let terminal_owner = service.terminal_for_test(&id);
    let mut state = terminal_owner.lock();
    let terminal = &mut state.terminal;
    terminal.watches.arm(
        owner("burst", "a"),
        RoomTerminalWatch::OutputContains {
            text: "ready-marker".into(),
        },
        OutputMatcher::new(&terminal.plain),
        false,
        FinishBinding::default(),
    );
    let now = Instant::now();
    let mut fired = terminal.apply_output(b"ready-", now);
    let mut burst = b"marker".to_vec();
    burst.extend(vec![b'x'; 32 * 1024]);
    fired.extend(terminal.apply_output(&burst, now));
    fired.extend(terminal.watches.on_output(&terminal.plain));
    let long_needle = format!("{}tail", "λ".repeat(10_000));
    terminal.watches.arm(
        owner("long-burst", "a"),
        RoomTerminalWatch::OutputContains {
            text: long_needle.clone(),
        },
        OutputMatcher::new(&terminal.plain),
        false,
        FinishBinding::default(),
    );
    for part in long_needle.as_bytes().chunks(1023) {
        fired.extend(terminal.apply_output(part, now));
    }
    let long_matched = fired.iter().any(|(owner, kind)| {
        owner.wake_id == "long-burst"
            && matches!(kind, RoomTerminalEventKind::OutputMatched { text } if text == &long_needle)
    });
    drop(state);
    service.end_scope("room-1");
    assert!(
        long_matched,
        "the matcher lost a needle larger than its text window"
    );
    assert!(fired.iter().any(|(owner, kind)| owner.wake_id == "burst"
        && matches!(kind,
        RoomTerminalEventKind::OutputMatched { text } if text == "ready-marker")));
}

#[tokio::test]
async fn a_late_output_wait_matches_a_marker_before_a_large_burst() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let offset = service.snapshot("room-1", &id).unwrap().output_offset;
    type_as(
        &service,
        &id,
        &agent("a"),
        "printf 'late-\\033[32mready\\033[0m'; printf '%32768s' x\r",
    )
    .await;
    until("all output before registering the wait", || async {
        service.pump_once();
        service
            .terminal_for_test(&id)
            .lock()
            .terminal
            .log
            .end_offset()
            > offset + 32768
    })
    .await;
    let waited = service
        .wait(
            "room-1",
            &id,
            "a",
            vec![RoomTerminalWatch::OutputContains {
                text: "late-ready".into(),
            }],
            Some(offset),
            Duration::from_millis(100),
        )
        .await
        .unwrap();
    service.end_scope("room-1");
    assert_eq!(
        waited.fired,
        Some(RoomTerminalEventKind::OutputMatched {
            text: "late-ready".into()
        })
    );
}

#[tokio::test]
async fn a_start_mark_alone_keeps_foreground_completion_available() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let terminal_owner = service.terminal_for_test(&id);
    let mut state = terminal_owner.lock();
    let terminal = &mut state.terminal;
    terminal.mark_tracking = false;
    terminal.apply_output(b"\x1b]133;C\x07", Instant::now());
    let tracking = terminal.mark_tracking;
    drop(state);
    service.end_scope("room-1");
    assert!(
        !tracking,
        "a start-only hook disabled the foreground fallback"
    );
}

/// Runs `call` on its own thread so a hang fails the test instead of
/// freezing it.
fn finishes_within<T: Send + 'static>(
    wait: Duration,
    call: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (done, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(call());
    });
    result.recv_timeout(wait).ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_that_stops_reading_does_not_lock_the_others() {
    let root = TempDir::new();
    let service = service(root.path());
    let blocked = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec![
                "sh".into(),
                "-c".into(),
                "stty -icanon -echo; echo NOT-READING; exec sleep 600".into(),
            ]),
        })
        .unwrap()
        .terminal_id;
    let other = open(&service, root.path()).terminal_id;
    until("the program to stop reading", || async {
        screen_has(&service, &blocked, "NOT-READING").await
    })
    .await;

    // Far more than the tty input buffer holds.
    let flood = {
        let service = service.clone();
        let blocked = blocked.clone();
        let runtime = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            runtime.block_on(service.input(
                "room-1",
                &blocked,
                &TerminalActor::User,
                &vec![b'x'; 64 * 1024],
            ))
        })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;

    let others_work = {
        let service = service.clone();
        let other = other.clone();
        finishes_within(Duration::from_secs(5), move || {
            service.pump_once();
            service.snapshot("room-1", &other).is_ok() && service.list("room-1").len() == 2
        })
    };
    assert_eq!(
        others_work,
        Some(true),
        "a stuck write locked every terminal"
    );
    let closed = {
        let service = service.clone();
        let blocked = blocked.clone();
        finishes_within(Duration::from_secs(5), move || {
            service.close("room-1", &blocked, &TerminalActor::User)
        })
    };
    assert!(
        matches!(closed, Some(Ok(()))),
        "the stuck terminal could not be closed"
    );
    assert!(flood.join().is_ok());
    service.end_scope("room-1");
}

/// What the user pasted before Ctrl-C must not run later: the interrupt
/// discards it, the shell that resumes reading gets only what is typed
/// afterwards, and the terminal says how much was dropped.
#[tokio::test]
async fn ctrl_c_discards_the_paste_it_overtakes() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec![
                "sh".into(),
                "-c".into(),
                "stty -icanon -echo; trap : INT; echo NOT-READING; sleep 600; \
                 stty sane; echo SHELL-IS-BACK; exec sh"
                    .into(),
            ]),
        })
        .unwrap()
        .terminal_id;
    until("the program to stop reading", || async {
        screen_has(&service, &id, "NOT-READING").await
    })
    .await;
    // Junk the program never reads, then a command a shell would run.
    let junk = vec![b'x'; 60 * 1024];
    let command = b"\necho STALE-$((6*7))\n";
    for paste in [&junk[..], &junk[..], &command[..]] {
        let queued = service
            .input("room-1", &id, &TerminalActor::User, paste)
            .await
            .unwrap();
        assert!(queued.accepted);
    }
    let paste_len = (2 * junk.len() + command.len()) as u64;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let interrupt = service
        .input("room-1", &id, &TerminalActor::User, b"\x03")
        .await
        .unwrap();
    assert!(interrupt.accepted);
    until("the shell to come back", || async {
        screen_has(&service, &id, "SHELL-IS-BACK").await
    })
    .await;
    // A fresh command works, and runs before anything stale could.
    let fresh = service
        .input(
            "room-1",
            &id,
            &TerminalActor::User,
            b"echo FRESH-$((6*7))\n",
        )
        .await
        .unwrap();
    assert!(fresh.accepted);
    until("the fresh command to run", || async {
        screen_has(&service, &id, "FRESH-42").await
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    service.pump_once();
    let snapshot = service.snapshot("room-1", &id).unwrap();
    assert!(
        !snapshot.screen_text.contains("STALE-42")
            && !snapshot.scrollback_text.contains("STALE-42"),
        "the discarded paste ran: {}{}",
        snapshot.scrollback_text,
        snapshot.screen_text
    );
    let dropped = snapshot.terminal.dropped_input_bytes;
    assert!(
        dropped > 0 && dropped < paste_len,
        "the terminal reports what the interrupt dropped, got {dropped} of {paste_len}"
    );
    service.end_scope("room-1");
}

#[tokio::test]
async fn a_needle_split_across_the_wait_registration_still_matches() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: agent("a"),
            command: Some(vec!["sleep".into(), "30".into()]),
        })
        .unwrap()
        .terminal_id;
    let terminal_owner = service.terminal_for_test(&id);
    let mut state = terminal_owner.lock();
    let terminal = &mut state.terminal;
    let now = Instant::now();
    let offset = terminal.log.end_offset();
    terminal.apply_output(b"ready-", now);
    let at_once = terminal.arm_watch(
        owner("split", "a"),
        RoomTerminalWatch::OutputContains {
            text: "ready-marker".into(),
        },
        Some(offset),
        now,
        true,
    );
    let fired = terminal.apply_output(b"marker", now);
    drop(state);
    service.end_scope("room-1");
    assert_eq!(at_once, None);
    assert!(
        fired.iter().any(|(owner, kind)| owner.wake_id == "split"
            && matches!(kind, RoomTerminalEventKind::OutputMatched { text } if text == "ready-marker")),
        "the half of the text that came before the wait was forgotten"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_stops_the_program_behind_a_blocked_paste() {
    let root = TempDir::new();
    let service = service(root.path());
    let id = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().to_path_buf(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec![
                "sh".into(),
                "-c".into(),
                "stty -icanon -echo; trap : INT; echo NOT-READING; sleep 600; \
                 echo SHELL-STILL-ALIVE; exec sleep 600"
                    .into(),
            ]),
        })
        .unwrap()
        .terminal_id;
    until("the program to stop reading", || async {
        screen_has(&service, &id, "NOT-READING").await
    })
    .await;
    let flood = {
        let service = service.clone();
        let id = id.clone();
        let runtime = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            runtime.block_on(service.input(
                "room-1",
                &id,
                &TerminalActor::User,
                &vec![b'x'; 64 * 1024],
            ))
        })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;

    let interrupt = service
        .input("room-1", &id, &TerminalActor::User, b"\x03")
        .await
        .unwrap();
    assert!(interrupt.accepted);
    until(
        "Ctrl-C to stop the program and leave the shell running",
        || async { screen_has(&service, &id, "SHELL-STILL-ALIVE").await },
    )
    .await;
    assert!(flood.join().is_ok());
    service.end_scope("room-1");
}

#[test]
fn an_output_read_never_waits_past_the_service_cap() {
    use super::service::{output_wait, MAX_WAIT};
    assert_eq!(output_wait(Duration::from_secs(600)), MAX_WAIT);
    assert_eq!(output_wait(Duration::from_secs(5)), Duration::from_secs(5));
}

#[test]
fn memory_limit_wakes_all_watch_kinds_with_the_limit() {
    let plain = super::plain_text::PlainText::new();
    let mut watches = super::events::WatchSet::default();
    for (number, watch) in [
        RoomTerminalWatch::Finished,
        RoomTerminalWatch::OutputContains {
            text: "never".into(),
        },
        RoomTerminalWatch::WaitingForInput,
    ]
    .into_iter()
    .enumerate()
    {
        watches.arm(
            WatchOwner {
                wake_id: format!("memory-{number}"),
                agent_id: "agent".into(),
            },
            watch,
            OutputMatcher::new(&plain),
            false,
            FinishBinding::default(),
        );
    }
    let fired = watches.on_memory_limit(32 * 1024 * 1024);
    assert_eq!(fired.len(), 3);
    assert!(fired.iter().all(|(_, kind)| matches!(
        kind,
        RoomTerminalEventKind::MemoryLimit {
            limit_bytes: 33554432
        }
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_output_flood_preserves_its_tail_and_leaves_other_terminals_responsive() {
    let root = TempDir::new();
    let service = service(root.path());
    let open = |command| OpenRoomTerminal {
        stdin: None,
        project_environment: Default::default(),
        scope: TerminalScope::room("room-1"),
        working_directory: root.path().to_path_buf(),
        cols: 80,
        rows: 24,
        title: None,
        opened_by: TerminalActor::User,
        command: Some(command),
    };
    let flood = service
        .open(open(vec![
            "python3".into(),
            "-c".into(),
            "import sys; sys.stdout.buffer.write(b'x'*8_000_000+b'FLOOD_END'); sys.stdout.flush()"
                .into(),
        ]))
        .unwrap()
        .terminal_id;
    let other = service
        .open(open(vec!["/bin/cat".into()]))
        .unwrap()
        .terminal_id;
    let reply = service
        .input("room-1", &other, &TerminalActor::User, b"OTHER_OK\n")
        .await
        .unwrap();
    assert!(reply.accepted);
    until("other terminal echo", || async {
        screen_has(&service, &other, "OTHER_OK").await
    })
    .await;
    until("flood tail before exit", || async {
        screen_has(&service, &flood, "FLOOD_END").await
    })
    .await;
    until("flood exits after output EOF", || async {
        service.list("room-1").iter().any(|terminal| {
            terminal.terminal_id == flood
                && matches!(
                    terminal.status,
                    super::types::RoomTerminalStatus::Ended { .. }
                )
        })
    })
    .await;
    service.end_scope("room-1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_waits_for_its_commit_without_holding_the_terminal_registry() {
    let root = TempDir::new();
    let service = service(root.path());
    let existing = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().into(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/cat".into()]),
        })
        .unwrap()
        .terminal_id;
    let (entered, started) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    struct Release(Option<std::sync::mpsc::Sender<()>>);
    impl Drop for Release {
        fn drop(&mut self) {
            if let Some(sender) = self.0.take() {
                let _ = sender.send(());
            }
        }
    }
    let release = Release(Some(release));
    let barrier = service.pause_writer_for_test(entered, released);
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let opener = service.clone();
    let directory = root.path().to_path_buf();
    let (done, completion) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let result = opener.open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: directory,
            cols: 80,
            rows: 24,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/cat".into()]),
        });
        let _ = done.send(result);
    });
    until("new terminal admitted while commit waits", || async {
        service.list("room-1").len() == 2
    })
    .await;
    assert!(
        matches!(
            completion.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ),
        "open acknowledged before its commit"
    );
    service
        .input(
            "room-1",
            &existing,
            &TerminalActor::User,
            b"DURING_COMMIT\n",
        )
        .await
        .unwrap();
    until("unrelated echo during commit", || async {
        screen_has(&service, &existing, "DURING_COMMIT").await
    })
    .await;
    drop(release);
    barrier.wait().unwrap();
    completion
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    thread.join().unwrap();
    service.end_scope("room-1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_parser_or_renderer_does_not_delay_another_terminals_echo() {
    {
        // A paused parser does not delay another terminals echo.
        unrelated_echo_while_screen_paused(false).await;
    }
    {
        // A paused renderer does not delay another terminals echo.
        unrelated_echo_while_screen_paused(true).await;
    }
}

async fn unrelated_echo_while_screen_paused(rendering: bool) {
    use base64::Engine as _;
    let root = TempDir::new();
    let service = service(root.path());
    let cat = || {
        service
            .open(OpenRoomTerminal {
                stdin: None,
                project_environment: Default::default(),
                scope: TerminalScope::room("room-1"),
                working_directory: root.path().into(),
                cols: 80,
                rows: 24,
                title: None,
                opened_by: TerminalActor::User,
                command: Some(vec!["/bin/cat".into()]),
            })
            .unwrap()
            .terminal_id
    };
    let busy = cat();
    let other = cat();
    let (entered, started) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    {
        let terminal_owner = service.terminal_for_test(&busy);
        let mut state = terminal_owner.lock();
        let hook = Some((entered, released));
        if rendering {
            state.terminal.screen.pause_text = hook;
        } else {
            state.terminal.screen.pause_feed = hook;
        }
    }
    let busy_writer = service.clone();
    let busy_runtime = tokio::runtime::Handle::current();
    let busy_thread = std::thread::spawn(move || {
        if rendering {
            busy_writer.snapshot("room-1", &busy).unwrap();
        } else {
            busy_runtime
                .block_on(busy_writer.input("room-1", &busy, &TerminalActor::User, b"BUSY\n"))
                .unwrap();
        }
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let writer = service.clone();
    let reader = service.clone();
    let runtime = tokio::runtime::Handle::current();
    let (done, completion) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let result = runtime.block_on(async {
            writer.resize("room-1", &other, 90, 30).unwrap();
            writer.snapshot("room-1", &other).unwrap();
            writer
                .input("room-1", &other, &TerminalActor::User, b"INDEPENDENT\n")
                .await
                .unwrap();
            let output = reader
                .read_output("room-1", &other, 0, Duration::from_millis(500))
                .await
                .unwrap();
            base64::engine::general_purpose::STANDARD
                .decode(output.data_base64)
                .unwrap()
        });
        let _ = done.send(result);
    });
    let echoed = completion.recv_timeout(Duration::from_millis(750));
    release.send(()).unwrap();
    busy_thread.join().unwrap();
    thread.join().unwrap();
    service.end_scope("room-1");
    assert!(
        echoed.is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains("INDEPENDENT")),
        "another terminal's echo waited for paused screen work"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exited_terminal_does_not_become_work_when_its_state_is_locked() {
    let root = TempDir::new();
    let service = service(root.path());
    let terminal = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().into(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/usr/bin/env".into(), "true".into()]),
        })
        .unwrap();
    let owner = service.terminal_for_test(&terminal.terminal_id);
    until("terminal exit", || async {
        service.pump_once();
        !owner.lock().terminal.is_running()
    })
    .await;
    assert!(!service.has_running_work());
    // Rendering or persistence of an exited terminal cannot invent a new work cycle.
    let state = owner.lock();
    assert!(
        !service.has_running_work(),
        "an exited PTY became busy solely because its state was locked"
    );
    drop(state);
    service.end_scope("room-1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_terminal_state_contention_remains_managed_work() {
    let root = TempDir::new();
    let service = service(root.path());
    let terminal = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().into(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/cat".into()]),
        })
        .unwrap();
    let owner = service.terminal_for_test(&terminal.terminal_id);
    let state = owner.lock();
    assert!(state.terminal.is_running());
    assert!(
        service.has_running_work(),
        "a busy live owner must still fence managed Stop"
    );
    drop(state);
    service.end_scope("room-1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_shell_state_lock_does_not_invent_managed_work() {
    let root = TempDir::new();
    let service = service(root.path());
    service.use_shell_for_test("/bin/bash");
    let terminal = open(&service, root.path());
    service
        .wait_for_settled_shell_for_test(&terminal.terminal_id)
        .await;
    assert!(!service.has_running_work());
    // A routine idle pump/persist lock must not turn an already-idle shell into managed work.
    let owner = service.terminal_for_test(&terminal.terminal_id);
    let state = owner.lock();
    assert!(state.terminal.is_running());
    assert!(
        !service.has_running_work(),
        "an idle shell became managed work solely because its state was locked"
    );
    drop(state);
    service.end_scope("room-1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_idle_sweep_does_not_clobber_concurrent_mark_busy() {
    let root = TempDir::new();
    let service = service(root.path());
    service.use_shell_for_test("/bin/bash");
    let terminal = open(&service, root.path());
    service
        .wait_for_settled_shell_for_test(&terminal.terminal_id)
        .await;
    let owner = service.terminal_for_test(&terminal.terminal_id);
    assert!(!service.has_running_work());

    // Capture an idle sweep epoch while holding the state lock (as pump_terminal
    // and has_running_work do before running session_sweep.has_jobs() unlocked).
    let stale_epoch = {
        let state = owner.lock();
        assert!(state.terminal.is_running());
        owner.work_epoch()
    };

    // A concurrent command submission marks the terminal busy while the sweep is
    // still in flight outside the lock.
    owner.mark_busy();

    // The stale idle sweep finishes and attempts to clear busy with its old epoch.
    assert!(
        owner.record_sweep_work(stale_epoch, false),
        "stale idle sweep must observe concurrent busy transition"
    );

    // Under lock contention (e.g. pump_terminal/snapshot holding owner.lock()),
    // managed-Stop checks must still see the terminal as busy.
    let state = owner.lock();
    assert!(
        service.has_running_work(),
        "stale idle sweep clobbered concurrent mark_busy() under lock contention"
    );
    drop(state);

    // Even when busy was already true when the idle sweep began, a newer
    // mark_busy() must advance the epoch and block the stale clear.
    let busy_epoch = {
        let _state = owner.lock();
        owner.work_epoch()
    };
    owner.mark_busy();
    assert!(
        owner.record_sweep_work(busy_epoch, false),
        "stale idle sweep captured while busy must not clobber a newer mark_busy()"
    );
    let state = owner.lock();
    assert!(
        service.has_running_work(),
        "stale idle sweep clobbered newer mark_busy() when already busy"
    );
    drop(state);

    // A fresh sweep captured at the current epoch (with no intervening mark_busy())
    // clears busy cleanly.
    let fresh_epoch = {
        let _state = owner.lock();
        owner.work_epoch()
    };
    assert!(!owner.record_sweep_work(fresh_epoch, false));
    let state = owner.lock();
    assert!(
        !service.has_running_work(),
        "fresh idle sweep should clear busy when no newer mark_busy() occurred"
    );
    drop(state);

    // An unlocked sweep that discovers background jobs marks busy and advances
    // the epoch, so a sibling stale idle sweep at the same epoch cannot clear it.
    assert!(owner.record_sweep_work(fresh_epoch, true));
    assert!(owner.record_sweep_work(fresh_epoch, false));
    let state = owner.lock();
    assert!(
        service.has_running_work(),
        "background job detected by sweep must remain busy despite sibling idle sweep"
    );
    drop(state);

    service.end_scope("room-1");
}

#[tokio::test]
async fn small_live_writes_share_one_terminal_reply() {
    use base64::Engine as _;
    let root = TempDir::new();
    let service = Arc::new(service(root.path()));
    let terminal = service.open(OpenRoomTerminal {
        stdin: None,
        project_environment: Default::default(), scope: TerminalScope::room("room-1"), working_directory: root.path().into(), cols: 100, rows: 30, title: None, opened_by: TerminalActor::User,
        command: Some(vec!["python3".into(), "-c".into(), "import os,time; time.sleep(.15); os.write(1,b'one'); time.sleep(.005); os.write(1,b'two'); time.sleep(1)".into()]),
    }).unwrap();
    let pumping = Arc::clone(&service);
    let pump = tokio::spawn(async move {
        loop {
            pumping.pump_once();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let result = service
        .read_output("room-1", &terminal.terminal_id, 0, Duration::from_secs(1))
        .await;
    pump.abort();
    let _ = pump.await;
    service
        .close("room-1", &terminal.terminal_id, &TerminalActor::User)
        .unwrap();
    let output = result.unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(output.data_base64)
            .unwrap(),
        b"onetwo"
    );
}

#[tokio::test]
async fn a_burst_shares_one_reply_for_up_to_four_frames() {
    let root = TempDir::new();
    let service = Arc::new(service(root.path()));
    // The program never stops writing, and the test takes in its output right before each look of
    // the reader: every look finds more, so only the limit of 64 ms ends a reply. A busy machine
    // makes a reply later, and one of ten in time is enough.
    let terminal = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().into(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec![
                "python3".into(),
                "-c".into(),
                "import os,time\nwhile True:\n os.write(1,b'x' * 16); time.sleep(.001)".into(),
            ]),
        })
        .unwrap();
    let pumping = Arc::clone(&service);
    let pump = tokio::spawn(async move {
        loop {
            pumping.pump_once();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let (mut offset, mut replies) = (0, Vec::new());
    for _ in 0..10 {
        let mut reply = Box::pin(service.read_output(
            "room-1",
            &terminal.terminal_id,
            offset,
            Duration::from_secs(2),
        ));
        let asked = Instant::now();
        let output = std::future::poll_fn(|context| {
            service.pump_once();
            reply.as_mut().poll(context)
        })
        .await
        .unwrap();
        replies.push(asked.elapsed());
        offset = output.next_offset;
    }
    pump.abort();
    let _ = pump.await;
    service
        .close("room-1", &terminal.terminal_id, &TerminalActor::User)
        .unwrap();
    assert!(
        replies
            .iter()
            .any(|took| *took < Duration::from_millis(128)),
        "a burst that keeps writing is answered after about four frames: {replies:?}"
    );
    assert!(
        replies
            .iter()
            .filter(|took| **took >= Duration::from_millis(60))
            .count()
            > 5,
        "a burst that keeps writing is not answered after one frame: {replies:?}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_terminal_an_agent_opens_cannot_read_the_kernels_secrets() {
    let kernel = crate::provider::state_confinement::tests::DummyKernelHome::new();
    let root = TempDir::new();
    let service = service(root.path());
    let summary = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: kernel.agent_environment(),
            scope: TerminalScope::room("room-1"),
            working_directory: kernel.workspace.clone(),
            cols: 200,
            rows: 60,
            title: None,
            opened_by: agent("agent-1"),
            command: Some(vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                format!("{}echo probe-done", kernel.probe_script()),
            ]),
        })
        .expect("an agent's terminal opens");
    until("the probe finishes", || {
        screen_has(&service, &summary.terminal_id, "probe-done")
    })
    .await;
    let snapshot = service.snapshot("room-1", &summary.terminal_id).unwrap();
    kernel.assert_confined(&format!(
        "{}{}",
        snapshot.scrollback_text, snapshot.screen_text
    ));
}

mod kernel_scope {
    use super::*;

    fn open_kernel(service: &RoomTerminalService, directory: &Path) -> RoomTerminalSummary {
        service
            .open(OpenRoomTerminal {
                stdin: None,
                project_environment: Default::default(),
                scope: TerminalScope::Kernel,
                working_directory: directory.to_path_buf(),
                cols: 100,
                rows: 30,
                title: None,
                opened_by: TerminalActor::User,
                command: None,
            })
            .expect("kernel terminal opens")
    }

    #[tokio::test]
    async fn a_kernel_terminal_and_a_room_terminal_never_see_each_other() {
        let root = TempDir::new();
        let service = service(root.path());
        let in_room = open(&service, root.path());
        let in_kernel = open_kernel(&service, root.path());
        assert_eq!(in_kernel.scope, TerminalScope::Kernel);
        assert_eq!(in_room.scope, TerminalScope::room("room-1"));

        let kernel_list = service.list(&TerminalScope::Kernel);
        assert_eq!(
            kernel_list
                .iter()
                .map(|t| &t.terminal_id)
                .collect::<Vec<_>>(),
            vec![&in_kernel.terminal_id]
        );
        let room_list = service.list("room-1");
        assert_eq!(
            room_list.iter().map(|t| &t.terminal_id).collect::<Vec<_>>(),
            vec![&in_room.terminal_id]
        );
        // Neither scope reaches the other's terminal by id.
        assert!(service.snapshot("room-1", &in_kernel.terminal_id).is_err());
        assert!(service
            .snapshot(&TerminalScope::Kernel, &in_room.terminal_id)
            .is_err());
        assert!(service
            .close("room-1", &in_kernel.terminal_id, &TerminalActor::User)
            .is_err());
        // Ending the Room leaves the kernel's terminal running.
        service.end_scope("room-1");
        assert!(service
            .snapshot(&TerminalScope::Kernel, &in_kernel.terminal_id)
            .is_ok());
        service.end_scope(&TerminalScope::Kernel);
    }

    #[tokio::test]
    async fn a_kernel_terminal_survives_a_restart_as_a_kernel_terminal() {
        let root = TempDir::new();
        let first = service(root.path());
        let id = open_kernel(&first, root.path()).terminal_id;
        first.shutdown();
        let second = service(root.path());
        let listed = second.list(&TerminalScope::Kernel);
        assert_eq!(
            listed.len(),
            1,
            "the kernel's terminal comes back in the kernel's list"
        );
        assert_eq!(listed[0].terminal_id, id);
        assert!(second.list("room-1").is_empty());
        second.end_scope(&TerminalScope::Kernel);
    }

    #[tokio::test]
    async fn closing_a_kernel_terminal_ends_everything_it_started() {
        let root = TempDir::new();
        let service = service(root.path());
        let id = open_kernel(&service, root.path()).terminal_id;
        let marker = root.path().join("child.pid");
        type_as_kernel(
            &service,
            &id,
            &format!("sleep 300 & echo $! > {}; wait\r", marker.display()),
        )
        .await;
        until("the child pid", || async {
            marker.exists()
                && std::fs::read_to_string(&marker).is_ok_and(|text| !text.trim().is_empty())
        })
        .await;
        let pid: i32 = std::fs::read_to_string(&marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "the child runs");
        service
            .close(&TerminalScope::Kernel, &id, &TerminalActor::User)
            .unwrap();
        until("the child to end", || async {
            unsafe { libc::kill(pid, 0) != 0 }
        })
        .await;
    }

    #[tokio::test]
    async fn a_kernel_command_ends_with_its_exit_code_and_tells_no_room() {
        let root = TempDir::new();
        let service = service(root.path());
        let id = service
            .open(OpenRoomTerminal {
                stdin: None,
                project_environment: Default::default(),
                scope: TerminalScope::Kernel,
                working_directory: root.path().to_path_buf(),
                cols: 100,
                rows: 30,
                title: None,
                opened_by: TerminalActor::User,
                command: Some(vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "echo ONE-SHOT; exit 3".into(),
                ]),
            })
            .unwrap()
            .terminal_id;
        until("the command to end", || async {
            service.pump_once();
            matches!(
                service
                    .snapshot(&TerminalScope::Kernel, &id)
                    .unwrap()
                    .terminal
                    .status,
                RoomTerminalStatus::Ended {
                    outcome: RoomTerminalOutcome::ProgramExited {
                        exit_code: Some(3),
                        ..
                    },
                    ..
                }
            )
        })
        .await;
        assert!(service
            .snapshot(&TerminalScope::Kernel, &id)
            .unwrap()
            .screen_text
            .contains("ONE-SHOT"));
        service.end_scope(&TerminalScope::Kernel);
    }

    async fn type_as_kernel(service: &RoomTerminalService, id: &str, input: &str) {
        service
            .input(
                &TerminalScope::Kernel,
                id,
                &TerminalActor::User,
                input.as_bytes(),
            )
            .await
            .expect("input is admitted");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_terminal_reaps_a_child_delayed_past_the_first_poll() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let root = TempDir::new();
    let service = service(root.path());
    let id = open(&service, root.path()).terminal_id;
    let owner = service.terminal_for_test(&id);
    let ready = Arc::new(AtomicBool::new(false));
    struct Release(Arc<AtomicBool>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let _release = Release(ready.clone());
    let (pending, reaped) = {
        let mut state = owner.lock();
        let run = state.terminal.run_id.clone().unwrap();
        state.pty.defer_reap_for_test(&run, ready.clone())
    };
    let closing = tokio::task::spawn_blocking({
        let service = service.clone();
        let id = id.clone();
        move || service.close("room-1", &id, &TerminalActor::User)
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !pending.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("close must reach the real pending child poll");
    assert!(
        !closing.is_finished(),
        "one-shot close must retain a reap owner after the first pending poll"
    );
    ready.store(true, Ordering::Release);
    tokio::time::timeout(Duration::from_secs(5), closing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        reaped.load(Ordering::Acquire),
        "close must observe the actual child exit before dropping its owner"
    );
    assert!(service.list("room-1").is_empty());
    assert!(!root
        .path()
        .join("terminals")
        .join(format!("{id}.json"))
        .exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row806_interactive_user_keystroke_echo_flushes_without_gather_delay() {
    use base64::Engine as _;
    let root = TempDir::new();
    let service = service(root.path());
    let terminal = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().into(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec!["/bin/cat".into()]),
        })
        .expect("cat terminal opens");
    let id = terminal.terminal_id;
    // Wait until the PTY is running and idle.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let initial = service
        .read_output("room-1", &id, 0, Duration::ZERO)
        .await
        .expect("initial read");
    let mut offset = initial.next_offset;

    let mut latencies_ms = Vec::new();
    for idx in 0..8u8 {
        let ch = b'a' + idx;
        let started = Instant::now();
        service
            .input("room-1", &id, &TerminalActor::User, &[ch])
            .await
            .expect("keystroke accepted");
        let out = service
            .read_output("room-1", &id, offset, Duration::from_secs(2))
            .await
            .expect("echo output");
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(out.data_base64)
            .unwrap();
        assert!(
            bytes.contains(&ch),
            "echo must contain typed byte {ch:?}, got {bytes:?}"
        );
        offset = out.next_offset;
        latencies_ms.push(elapsed_ms);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    service.close("room-1", &id, &TerminalActor::User).unwrap();
    latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let median_ms = latencies_ms[latencies_ms.len() / 2];
    assert!(
        median_ms < 14.0,
        "interactive keystroke echo must flush without the 16ms gather sleep (median={median_ms:.2}ms, all={latencies_ms:?})"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row806_idle_pty_output_wakes_pump_immediately_without_100ms_poll() {
    use base64::Engine as _;
    let root = TempDir::new();
    let service = service(root.path());
    // Wait past ACTIVE_PUMP_WINDOW (500ms) so pump_task drops to PUMP_INTERVAL (100ms),
    // then print a marker and check read_output wakes immediately via PtyOutputSignal.
    let terminal = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().into(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec![
                "python3".into(),
                "-c".into(),
                "import os,sys,time\nos.write(1,b'READY\\n')\ntime.sleep(0.65)\nt0=time.time()\nos.write(1,f'PING:{t0:.6f}\\n'.encode())\ntime.sleep(1.0)".into(),
            ]),
        })
        .expect("python terminal opens");
    let id = terminal.terminal_id;
    let mut offset = 0u64;
    let mut saw_ready = false;
    while !saw_ready {
        let out = service
            .read_output("room-1", &id, offset, Duration::from_secs(3))
            .await
            .expect("ready read");
        offset = out.next_offset;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(out.data_base64)
            .unwrap();
        if String::from_utf8_lossy(&bytes).contains("READY") {
            saw_ready = true;
        }
    }
    let out = service
        .read_output("room-1", &id, offset, Duration::from_secs(3))
        .await
        .expect("ping read");
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(out.data_base64)
        .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    let sent_s: f64 = text
        .split("PING:")
        .nth(1)
        .and_then(|s| s.lines().next())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or_else(|| panic!("expected PING timestamp in {text:?}"));
    let lag_ms = (now_s - sent_s) * 1000.0;
    service.close("room-1", &id, &TerminalActor::User).unwrap();
    // On main without PtyOutputSignal wakeup, pump_task sleeps PUMP_INTERVAL (100ms) + GATHER_FRAME (16ms) => ~65-120ms lag.
    // With PtyOutputSignal wakeup, pump_task drains within ~1ms (plus 16ms gather for non-interactive output) => < 40ms.
    assert!(
        lag_ms < 45.0,
        "idle PTY output must wake pump_task via PtyOutputSignal without waiting for 100ms PUMP_INTERVAL (lag={lag_ms:.2}ms)"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row806_user_input_cancels_in_flight_burst_gather_sleep() {
    use base64::Engine as _;
    let root = TempDir::new();
    let service = Arc::new(service(root.path()));
    // Print continuous small chunks every 6ms (keeping read_output inside GATHER_FRAME/GATHER_LIMIT)
    // while simultaneously accepting stdin and echoing uppercase markers immediately.
    let terminal = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().into(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec![
                "python3".into(),
                "-c".into(),
                "import os,select,time\nos.write(1,b'START\\n')\nend=time.time()+3.0\nwhile time.time()<end:\n os.write(1,b'.')\n r,_,_=select.select([0],[],[],0.006)\n if r:\n  b=os.read(0,64)\n  if b: os.write(1,b'ECHO:'+b)\n".into(),
            ]),
        })
        .expect("burst terminal opens");
    let id = terminal.terminal_id;
    let mut offset = 0u64;
    let mut started_ok = false;
    while !started_ok {
        let out = service
            .read_output("room-1", &id, offset, Duration::from_secs(2))
            .await
            .expect("start read");
        offset = out.next_offset;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(out.data_base64)
            .unwrap();
        if String::from_utf8_lossy(&bytes).contains("START") {
            started_ok = true;
        }
    }
    // Start a read_output that enters GATHER_FRAME on the dot stream, then send user input mid-gather.
    let reader = {
        let service = Arc::clone(&service);
        let id = id.clone();
        tokio::spawn(async move {
            service
                .read_output("room-1", &id, offset, Duration::from_secs(2))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(8)).await;
    let t_input = Instant::now();
    service
        .input("room-1", &id, &TerminalActor::User, b"Q\n")
        .await
        .expect("burst input accepted");
    let first_out = reader.await.unwrap().expect("reader returns");
    let cancel_ms = t_input.elapsed().as_secs_f64() * 1000.0;
    let mut combined = base64::engine::general_purpose::STANDARD
        .decode(first_out.data_base64)
        .unwrap();
    offset = first_out.next_offset;
    while !String::from_utf8_lossy(&combined).contains("ECHO:Q")
        && t_input.elapsed() < Duration::from_secs(2)
    {
        let out = service
            .read_output("room-1", &id, offset, Duration::from_secs(2))
            .await
            .expect("echo follow read");
        offset = out.next_offset;
        combined.extend(
            base64::engine::general_purpose::STANDARD
                .decode(out.data_base64)
                .unwrap(),
        );
    }
    let echo_ms = t_input.elapsed().as_secs_f64() * 1000.0;
    service.close("room-1", &id, &TerminalActor::User).unwrap();
    assert!(
        String::from_utf8_lossy(&combined).contains("ECHO:Q"),
        "must observe echoed marker"
    );
    assert!(
        cancel_ms < 20.0 && echo_ms < 30.0,
        "user input must cancel in-flight gather sleep and flush echo promptly (cancel={cancel_ms:.2}ms, echo={echo_ms:.2}ms)"
    );
}

#[cfg(target_os = "linux")]
fn proc_self_syscr() -> u64 {
    let io = std::fs::read_to_string("/proc/self/io").expect("read /proc/self/io");
    io.lines()
        .find_map(|line| line.strip_prefix("syscr:"))
        .expect("syscr line in /proc/self/io")
        .trim()
        .parse()
        .expect("parse syscr")
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2374_idle_terminal_does_not_poll_proc_and_keeps_fast_echo() {
    use base64::Engine as _;
    let root = TempDir::new();
    let service = service(root.path());
    service.use_shell_for_test("/bin/bash");
    let terminal = open(&service, root.path());
    let id = terminal.terminal_id;
    service.wait_for_settled_shell_for_test(&id).await;
    // Allow initial scrollback save (PERSIST_INTERVAL = 1s) and process_resources'
    // initial 2s (8 x 250ms) monitor cadence + 1s sampler pause to settle.
    tokio::time::sleep(Duration::from_millis(3500)).await;

    let owner = service.terminal_for_test(&id);
    let ticks_before = owner.pump_ticks_for_test();
    let before = proc_self_syscr();
    let t0 = Instant::now();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let elapsed = t0.elapsed().as_secs_f64();
    let after = proc_self_syscr();
    let ticks_delta = owner.pump_ticks_for_test() - ticks_before;
    let idle_reads_per_sec = (after.saturating_sub(before)) as f64 / elapsed;
    assert_eq!(
        ticks_delta, 0,
        "an idle Terminal pump task must not wake while nothing happens (woke {ticks_delta} times in {elapsed:.2}s)"
    );
    assert!(
        idle_reads_per_sec < 200.0,
        "an idle Terminal must not poll /proc or wake repeatedly (measured {idle_reads_per_sec:.1} reads/s over {elapsed:.2}s)"
    );

    // Interactive echo must still wake immediately from deep idle.
    let snap = service.snapshot("room-1", &id).unwrap();
    let mut offset = snap.output_offset;
    let t_key = Instant::now();
    service
        .input("room-1", &id, &TerminalActor::User, b"echo ROW2374_ECHO\n")
        .await
        .expect("input accepted");
    let mut collected = String::new();
    let mut first_echo_ms = None;
    while !collected.contains("ROW2374_ECHO") && t_key.elapsed() < Duration::from_secs(3) {
        let out = service
            .read_output("room-1", &id, offset, Duration::from_secs(2))
            .await
            .expect("echo read");
        offset = out.next_offset;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(out.data_base64)
            .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        if first_echo_ms.is_none() && !text.is_empty() {
            first_echo_ms = Some(t_key.elapsed().as_secs_f64() * 1000.0);
        }
        collected.push_str(&text);
    }
    assert!(
        collected.contains("ROW2374_ECHO"),
        "expected echoed command output, got {collected:?}"
    );
    let echo_ms = first_echo_ms.expect("received echoed bytes");
    assert!(
        echo_ms < 80.0,
        "keystroke echo from idle must stay prompt (first_echo={echo_ms:.2}ms)"
    );

    // Running output must still stream completely.
    service
        .input("room-1", &id, &TerminalActor::User, b"seq 1 15\n")
        .await
        .expect("seq input accepted");
    let mut seq_out = String::new();
    let seq_start = Instant::now();
    while !seq_out.contains("\n15") && seq_start.elapsed() < Duration::from_secs(3) {
        let out = service
            .read_output("room-1", &id, offset, Duration::from_secs(2))
            .await
            .expect("seq read");
        offset = out.next_offset;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(out.data_base64)
            .unwrap();
        seq_out.push_str(&String::from_utf8_lossy(&bytes));
    }
    assert!(
        seq_out.contains("15"),
        "expected seq output, got {seq_out:?}"
    );

    // Return to idle after command completes and verify pump ticks stop and reads/s stays low.
    service.wait_for_settled_shell_for_test(&id).await;
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let ticks_before2 = owner.pump_ticks_for_test();
    let before2 = proc_self_syscr();
    let t1 = Instant::now();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let after2 = proc_self_syscr();
    let ticks_delta2 = owner.pump_ticks_for_test() - ticks_before2;
    let post_cmd_reads = (after2.saturating_sub(before2)) as f64 / t1.elapsed().as_secs_f64();
    assert_eq!(
        ticks_delta2, 0,
        "terminal pump task must sleep indefinitely again after running output (woke {ticks_delta2} times)"
    );
    assert!(
        post_cmd_reads < 200.0,
        "terminal must return to zero-poll idle after running output (measured {post_cmd_reads:.1} reads/s)"
    );

    // Closing the terminal leaves no polling behind.
    service.close("room-1", &id, &TerminalActor::User).unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let before3 = proc_self_syscr();
    let t2 = Instant::now();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let after3 = proc_self_syscr();
    let closed_reads = (after3.saturating_sub(before3)) as f64 / t2.elapsed().as_secs_f64();
    assert!(
        closed_reads < 200.0,
        "closed terminal must not poll (measured {closed_reads:.1} reads/s)"
    );
}

#[cfg(all(unix, target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2374_handover_release_and_restart_recovery_do_not_poll() {
    use base64::Engine as _;
    let root = TempDir::new();
    let first = service(root.path());
    first.use_shell_for_test("/bin/bash");
    let terminal = open(&first, root.path());
    let id = terminal.terminal_id;
    first.wait_for_settled_shell_for_test(&id).await;

    // Hold for hot-reload handover, then release (aborted swap): must resume
    // cleanly, accept input, and return to zero-poll idle.
    let handovers = first.hand_over().expect("hand over running terminal");
    assert_eq!(handovers.len(), 1);
    drop(handovers);
    first.release_handover();
    let mut cursor = first.snapshot("room-1", &id).unwrap().output_offset;
    first
        .input("room-1", &id, &TerminalActor::User, b"echo AFTER_RELEASE\n")
        .await
        .expect("input after handover release");
    let mut text = String::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !text.contains("AFTER_RELEASE") && Instant::now() < deadline {
        let out = first
            .read_output("room-1", &id, cursor, Duration::from_secs(2))
            .await
            .expect("read after release");
        cursor = out.next_offset;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(out.data_base64)
            .unwrap();
        text.push_str(&String::from_utf8_lossy(&bytes));
    }
    assert!(
        text.contains("AFTER_RELEASE"),
        "released handover terminal must respond, got {text:?}"
    );
    first.wait_for_settled_shell_for_test(&id).await;
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let owner1 = first.terminal_for_test(&id);
    let ticks_before = owner1.pump_ticks_for_test();
    let before = proc_self_syscr();
    let t0 = Instant::now();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let after = proc_self_syscr();
    let ticks_delta = owner1.pump_ticks_for_test() - ticks_before;
    let release_reads = (after.saturating_sub(before)) as f64 / t0.elapsed().as_secs_f64();
    assert_eq!(
        ticks_delta, 0,
        "released terminal pump task must sleep indefinitely when idle (woke {ticks_delta} times)"
    );
    assert!(
        release_reads < 200.0,
        "released terminal must settle to idle without polling (measured {release_reads:.1} reads/s)"
    );

    // Kernel restart: shut down first service, restore second from disk (which
    // keeps the ended record), and open a fresh Terminal after restart.
    first.shutdown();
    drop(first);
    let second = service(root.path());
    second.use_shell_for_test("/bin/bash");
    let after_restart = open(&second, root.path());
    let id2 = after_restart.terminal_id;
    second.wait_for_settled_shell_for_test(&id2).await;
    tokio::time::sleep(Duration::from_millis(3500)).await;

    let owner2 = second.terminal_for_test(&id2);
    let ticks_before2 = owner2.pump_ticks_for_test();
    let before2 = proc_self_syscr();
    let t1 = Instant::now();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after2 = proc_self_syscr();
    let ticks_delta2 = owner2.pump_ticks_for_test() - ticks_before2;
    let restart_reads = (after2.saturating_sub(before2)) as f64 / t1.elapsed().as_secs_f64();
    assert_eq!(
        ticks_delta2, 0,
        "terminal after restart must sleep indefinitely when idle (woke {ticks_delta2} times)"
    );
    assert!(
        restart_reads < 200.0,
        "terminal after restart must settle to idle without polling (measured {restart_reads:.1} reads/s)"
    );
    second.close("room-1", &id2, &TerminalActor::User).unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2374_pty_eof_before_exit_still_reaps_child_without_hanging() {
    let root = TempDir::new();
    let service = service(root.path());
    // Close stdio descriptors (triggering PTY EOF) 200ms before the process
    // actually exits, so output_closed arrives before poll_process_state sees Exited.
    let terminal = service
        .open(OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: TerminalScope::room("room-1"),
            working_directory: root.path().into(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: TerminalActor::User,
            command: Some(vec![
                "/bin/sh".into(),
                "-c".into(),
                "exec 0>&- 1>&- 2>&-; sleep 0.25; exit 0".into(),
            ]),
        })
        .expect("open eof-before-exit terminal");
    let id = terminal.terminal_id;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snap = service.snapshot("room-1", &id).unwrap();
        if matches!(
            snap.terminal.status,
            RoomTerminalStatus::Ended {
                outcome: RoomTerminalOutcome::ProgramExited {
                    exit_code: Some(0),
                    ..
                },
                ..
            }
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "terminal stayed running after PTY EOF preceded process exit: {:?}",
            snap.terminal.status
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    service.close("room-1", &id, &TerminalActor::User).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2374_managed_idle_transition_is_reported_after_external_has_running_work_probe() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = TempDir::new();
    let store = crate::durable_state::DurableKernelStateStore::open(
        root.path().join("managed-activity.sqlite"),
    )
    .unwrap();
    let gate = crate::boundary_stores::ManagedKernelQuiescenceGate::restore(
        store,
        "row-2374-kernel".into(),
        Arc::new(std::sync::Mutex::new(())),
    )
    .unwrap();
    let transitions = Arc::new(AtomicUsize::new(0));
    let transitions_cb = Arc::clone(&transitions);
    let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        transitions_cb.fetch_add(1, Ordering::AcqRel);
    });

    let service = service(root.path());
    service.use_shell_for_test("/bin/bash");
    service.link_managed_kernel(gate, Arc::downgrade(&callback));

    let terminal = open(&service, root.path());
    let id = terminal.terminal_id;
    // Wait until the shell has reached its prompt, then simulate an external
    // managed-kernel probe clearing BUSY_BIT via has_running_work() while
    // ManagedWork still believes work is active.
    let owner = service.terminal_for_test(&id);
    service.wait_for_settled_shell_for_test(&id).await;

    // Mark busy and record working=true in ManagedWork (holding the owner lock
    // during report_work() models a live busy terminal whose lock is contended),
    // then clear BUSY_BIT externally via owner.has_running_work() without calling report_work().
    owner.mark_busy();
    {
        let _held = owner.lock();
        service.report_work();
    }
    let before = transitions.load(Ordering::Acquire);
    assert!(!owner.has_running_work());
    // The next pump_terminal tick must still deliver the idle transition to ManagedWork.
    service.pump_once();
    assert!(
        transitions.load(Ordering::Acquire) > before,
        "pump_terminal must report idle transition even when BUSY_BIT was cleared externally by has_running_work()"
    );
    service.close("room-1", &id, &TerminalActor::User).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2374_overdue_persist_during_pending_save_does_not_spin_at_1ms() {
    let root = TempDir::new();
    let service = service(root.path());
    service.use_shell_for_test("/bin/bash");
    let terminal = open(&service, root.path());
    let id = terminal.terminal_id;
    service.wait_for_settled_shell_for_test(&id).await;

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let _pause = service.pause_writer_for_test(entered_tx, release_rx);
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let owner = service.terminal_for_test(&id);
    // Simulate an in-flight pending_save plus new output whose unsaved_since is
    // already past PERSIST_INTERVAL (2s old).
    let overdue = Instant::now() - Duration::from_secs(2);
    {
        let mut state = owner.lock();
        state.terminal.unsaved_since = Some(overdue);
    }
    let wait1 = service
        .pump_terminal(&owner, true)
        .expect("terminal still running");
    let sleep1 = wait1
        .sleep_for_test()
        .expect("pending save schedules retry");
    assert!(
        sleep1 >= Duration::from_millis(50),
        "pending_save must not spin tighter than PUMP_INTERVAL (got {sleep1:?})"
    );
    // New output arrives while pending_save is still blocked, making unsaved_since overdue again.
    {
        let mut state = owner.lock();
        assert!(state.terminal.pending_save.is_some());
        state.terminal.unsaved_since = Some(overdue);
    }
    let wait2 = service
        .pump_terminal(&owner, true)
        .expect("terminal still running");
    let sleep2 = wait2
        .sleep_for_test()
        .expect("pending save with overdue unsaved_since schedules retry");
    assert!(
        sleep2 >= Duration::from_millis(50),
        "overdue unsaved_since while pending_save is in flight must not spin at 1ms (got {sleep2:?})"
    );

    release_tx.send(()).unwrap();
    service.close("room-1", &id, &TerminalActor::User).unwrap();
}
