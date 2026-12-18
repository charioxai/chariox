//! Row 575: `chariox.privileged.run` through the real MCP router and real child
//! processes. A fake `sudo` stands in for the setuid program: it reads the
//! password from stdin the way `sudo -S` does, records how it was started, and
//! then runs the command. The real sudo is the live drill.
use super::tests::{fixture, Fixture};
use super::vault_tests::{call, names, unlock};
use super::*;
use serde_json::json;

// The public tool names, pinned literally so these tests also run on the base.
const RUN: &str = "chariox.privileged.run";
const CAPTURE: &str = "chariox.vault.capture_command";
const USE_ENV: &str = "chariox.vault.use_env";
const COPY_FOR_USE: &str = "chariox.vault.copy_for_use";
const WRITE_FILE: &str = "chariox.vault.write_file";
const GENERATE: &str = "chariox.vault.generate";
const HTTP: &str = "chariox.http_request_with_credential";
const SECRET: &str = "pw-9f8e7d6c5b4a-sudo-canary";
const OTHER: &str = "pw-1a2b3c4d5e6f-other-canary";

fn workspace(f: &Fixture) -> std::path::PathBuf {
    f.run.working_directory().unwrap().to_path_buf()
}

fn machine(f: &Fixture) -> String {
    f.state.owned.config_projection.snapshot().daemon_id
}

/// A sudo that accepts exactly `accepts`, echoes what it typed the way a
/// terminal would, records its argv and environment, and runs the command. An
/// empty `accepts` is a NOPASSWD rule: it never reads stdin.
fn fake_sudo(dir: &std::path::Path, accepts: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    let asks = if accepts.is_empty() {
        String::new()
    } else {
        format!(
            "IFS= read -r typed\n\
             if [ \"$typed\" != '{accepts}' ]; then\n\
               echo 'Sorry, try again.' >&2\n\
               echo 'sudo: 1 incorrect password attempt' >&2\n\
               exit 1\n\
             fi\n\
             echo \"typed $typed\" >&2\n"
        )
    };
    let script = format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$@\" > '{dir}/argv'\n\
         env > '{dir}/env'\n\
         {asks}\
         shift 5\n\
         exec \"$@\"\n",
        dir = dir.display()
    );
    let path = dir.join("sudo");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The owner's Machine login entry for `kernel_id`.
async fn sudo_entry(f: &Fixture, name: &str, value: &str, kernel_id: &str) -> String {
    use crate::local::{LocalDaemonResponse, OwnerVaultRequest, OwnerVaultResult, VaultPassphrase};
    let created = owner(
        f,
        crate::local::KernelConnectionClass::Terminal,
        OwnerVaultRequest::Create {
            name: name.into(),
            kind: "Machine login".into(),
            use_binding: crate::config::VaultUseBinding {
                target: crate::config::VaultUseTarget::MachineLogin {
                    kernel_id: kernel_id.into(),
                },
                value_kind: crate::config::VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
            value: VaultPassphrase::new(value),
        },
    )
    .await
    .unwrap();
    let LocalDaemonResponse::OwnerVault {
        result: OwnerVaultResult::Saved { id },
    } = created
    else {
        panic!("owner machine login creation failed")
    };
    id
}

fn with_fake_sudo(f: &Fixture, accepts: &str) -> std::path::PathBuf {
    let dir = workspace(f).join("fake-sudo");
    std::fs::create_dir_all(&dir).unwrap();
    fake_sudo(&dir, accepts);
    std::env::set_var(
        "PATH",
        format!(
            "{}:{}",
            dir.display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    dir
}

#[tokio::test]
async fn the_owners_agent_runs_a_command_with_sudo_and_never_sees_the_password() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    assert!(names(&f).iter().any(|name| name == RUN));
    let dir = with_fake_sudo(&f, SECRET);
    let handle = sudo_entry(&f, "sudo", SECRET, &machine(&f)).await;
    let arguments = json!({"credential_id": handle,
        "argv": ["/bin/sh", "-c", "echo ran; cat; exit 7"]});
    assert!(!arguments.to_string().contains(SECRET));
    let used = call(&f, RUN, arguments).await.unwrap();
    let mask = format!("[vault:{handle}]");
    assert_eq!(
        used,
        json!({"status": "exited", "exit_code": 7, "stdout": "ran\n",
            "stderr": format!("typed {mask}\n"), "machine": machine(&f),
            "ran_as": "root", "truncated": false})
    );
    assert!(!used.to_string().contains(SECRET));
    // Sudo got the password on stdin only: not in its words, not in its environment.
    let argv = std::fs::read_to_string(dir.join("argv")).unwrap();
    // The program that ends the command is an absolute path, found before sudo asks for anything.
    let words: Vec<_> = argv.lines().collect();
    assert_eq!(
        &words[..9],
        [
            "-S",
            "-k",
            "-p",
            "",
            "--",
            "sh",
            "-c",
            "exec \"$@\" </dev/null",
            "sh"
        ]
    );
    assert!(
        words[9].starts_with('/')
            && words[9]
                .rsplit('/')
                .next()
                .is_some_and(|name| name == "timeout" || name == "gtimeout"),
        "{argv}"
    );
    assert_eq!(&words[10..14], ["-k", "3", "120", "/bin/sh"]);
    let env = std::fs::read_to_string(dir.join("env")).unwrap();
    for text in [&argv, &env] {
        assert!(!text.contains(SECRET), "{text}");
    }
    let names: Vec<_> = env.lines().filter_map(|l| l.split('=').next()).collect();
    for name in &names {
        assert!(
            [
                "PATH",
                "LC_ALL",
                "LANGUAGE",
                "CHARIOX_AGENT_WAKE_ID",
                "PWD",
                "SHLVL",
                "_",
                "OLDPWD"
            ]
            .contains(name),
            "{name}"
        );
    }
    let turn = f.run.session_id().to_string();
    let session = serde_json::to_string(&f.state.owned.session_snapshot(&turn).unwrap()).unwrap();
    assert!(!session.contains(SECRET));
    let activity = f
        .state
        .home_runtime_secret_service()
        .unwrap()
        .vault_activity(&handle)
        .unwrap();
    let agent_id = f.run.agent_instance_id().unwrap();
    assert!(
        activity
            .iter()
            .any(|row| row.event == format!("Used at machine {} by {agent_id}", machine(&f))),
        "{activity:?}"
    );
    assert!(
        !activity.iter().any(|row| row.event.contains(SECRET)),
        "{activity:?}"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_wrong_password_is_refused_with_the_next_step_and_nothing_runs() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    with_fake_sudo(&f, SECRET);
    let handle = sudo_entry(&f, "wrong", OTHER, &machine(&f)).await;
    let marker = workspace(&f).join("must-not-run");
    let refused = call(
        &f,
        RUN,
        json!({"credential_id": handle, "argv": ["/usr/bin/touch", marker]}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("wrong_password"), "{refused}");
    assert!(
        refused.contains("Ask the owner to update the entry"),
        "{refused}"
    );
    for value in [SECRET, OTHER] {
        assert!(!refused.contains(value), "{refused}");
    }
    assert!(!marker.exists());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn an_entry_for_another_machine_or_another_machine_is_refused_before_any_run() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let dir = with_fake_sudo(&f, SECRET);
    let elsewhere = sudo_entry(&f, "else", SECRET, "other-kernel").await;
    let refused = call(
        &f,
        RUN,
        json!({"credential_id": elsewhere, "argv": ["/bin/true"]}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("entry_wrong_machine"), "{refused}");
    assert!(refused.contains("Machine login"), "{refused}");
    assert!(refused.contains(&machine(&f)), "{refused}");
    let here = sudo_entry(&f, "here", SECRET, &machine(&f)).await;
    let refused = call(
        &f,
        RUN,
        json!({"credential_id": here, "argv": ["/bin/true"], "machine": "kernel-not-mine"}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("machine_unknown"), "{refused}");
    assert!(refused.contains("kernel-not-mine's Vault"), "{refused}");
    assert!(
        refused.contains("Room homed on kernel-not-mine"),
        "{refused}"
    );
    for bad in [
        json!({"credential_id": "missing", "argv": ["/bin/true"]}),
        json!({"credential_id": here, "argv": []}),
        json!({"credential_id": here, "argv": ["/bin/true"], "timeout_seconds": 0}),
        json!({"credential_id": here, "argv": ["/bin/true"], "env": {"A": "b"}}),
    ] {
        assert!(call(&f, RUN, bad.clone()).await.is_err(), "{bad}");
    }
    // None of the refusals reached sudo.
    assert!(!dir.join("argv").exists());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_command_that_outlives_its_timeout_is_ended_inside_sudo() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    with_fake_sudo(&f, SECRET);
    let handle = sudo_entry(&f, "slow", SECRET, &machine(&f)).await;
    let started = std::time::Instant::now();
    let slow = call(
        &f,
        RUN,
        json!({"credential_id": handle, "argv": ["/bin/sleep", "30"], "timeout_seconds": 1}),
    )
    .await
    .unwrap();
    assert_eq!(slow["status"], "timed_out");
    assert!(started.elapsed() < Duration::from_secs(10));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_sudo_that_never_reads_the_password_still_gives_the_command_no_input() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    // A NOPASSWD rule (or a kernel that is already root): sudo leaves the pipe unread.
    with_fake_sudo(&f, "");
    let handle = sudo_entry(&f, "nopasswd", SECRET, &machine(&f)).await;
    let used = call(
        &f,
        RUN,
        json!({"credential_id": handle, "argv": ["/bin/cat"]}),
    )
    .await
    .unwrap();
    assert_eq!(used["stdout"], "", "{used}");
    assert_eq!(used["exit_code"], 0);
    assert!(!used.to_string().contains(SECRET));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_command_that_ignores_the_stop_request_is_still_reported_as_timed_out() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    with_fake_sudo(&f, SECRET);
    let handle = sudo_entry(&f, "stubborn", SECRET, &machine(&f)).await;
    let started = std::time::Instant::now();
    let slow = call(
        &f,
        RUN,
        json!({"credential_id": handle, "timeout_seconds": 1,
            "argv": ["/bin/sh", "-c", "trap '' TERM; exec sleep 30"]}),
    )
    .await
    .unwrap();
    assert_eq!(slow["status"], "timed_out", "{slow}");
    assert!(started.elapsed() < Duration::from_secs(12));
    // A command that kills itself at once is not a timeout.
    let killed = call(
        &f,
        RUN,
        json!({"credential_id": handle, "argv": ["/bin/sh", "-c", "kill -9 $$"]}),
    )
    .await
    .unwrap();
    assert_eq!(killed["status"], "exited", "{killed}");
    assert_eq!(killed["exit_code"], 137);
    f.state.shutdown_cleanup().await.unwrap();
}

#[test]
fn sudos_own_refusals_each_name_the_next_step_and_a_command_failure_passes_through() {
    use super::super::agent_process_watch::{KernelCommandExit, KernelCommandOutput};
    let said = |code: i32, stdout: &str, stderr: &str| KernelCommandOutput {
        exit: KernelCommandExit::Exited(code),
        stdout: zeroize::Zeroizing::new(stdout.as_bytes().to_vec()),
        stderr: zeroize::Zeroizing::new(stderr.as_bytes().to_vec()),
        truncated: false,
    };
    for (stderr, word, next) in [
        (
            "sudo: 3 incorrect password attempts",
            "wrong_password",
            "update the entry",
        ),
        (
            "lane is not in the sudoers file.",
            "not_in_sudoers",
            "adds that user to sudoers",
        ),
        (
            "Sorry, user lane is not allowed to execute '/bin/x' as root",
            "command_not_allowed",
            "widens the rule",
        ),
        (
            "sudo: sorry, you must have a tty to run sudo",
            "needs_terminal",
            "!requiretty",
        ),
        (
            "sudo: The \"no new privileges\" flag is set",
            "kernel_cannot_elevate",
            "NoNewPrivileges",
        ),
    ] {
        let refusal = refusal_for(&said(1, "", stderr)).unwrap();
        assert!(
            refusal.starts_with(word) && refusal.contains(next),
            "{refusal}"
        );
    }
    // A command that printed something, or failed on its own, is its own result.
    assert!(refusal_for(&said(1, "output", "sudo: 3 incorrect password attempts")).is_none());
    assert!(refusal_for(&said(2, "", "grep: no such file")).is_none());
    assert!(refusal_for(&said(0, "", "")).is_none());
}

fn refusal_for(output: &super::super::agent_process_watch::KernelCommandOutput) -> Option<String> {
    super::super::vault_command::sudo_refusal(output, "nelpx")
}

async fn owner(
    f: &Fixture,
    class: crate::local::KernelConnectionClass,
    request: crate::local::OwnerVaultRequest,
) -> Result<crate::local::LocalDaemonResponse, String> {
    let request = crate::local::LocalDaemonRequest::OwnerVault(request);
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "owner-sudo",
        None,
        None,
        &request,
    );
    command.caller.connection_class = Some(class);
    f.router
        .dispatch(command, request)
        .await
        .map_err(|error| error.to_string())
}

async fn owner_entry(f: &Fixture, value: &str) -> String {
    sudo_entry(f, "sudo", value, &machine(f)).await
}

#[tokio::test]
async fn the_owner_runs_the_same_request_and_gets_the_same_result() {
    use crate::local::{
        KernelConnectionClass, LocalDaemonResponse, OwnerVaultRequest, OwnerVaultResult,
    };
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    with_fake_sudo(&f, SECRET);
    let id = owner_entry(&f, SECRET).await;
    let run = |class, id: &str, argv: Vec<&str>| {
        owner(
            &f,
            class,
            OwnerVaultRequest::RunPrivileged {
                id: id.into(),
                argv: argv.into_iter().map(str::to_string).collect(),
                machine: None,
                timeout_seconds: None,
            },
        )
    };
    let LocalDaemonResponse::OwnerVault {
        result: OwnerVaultResult::PrivilegedRun { outcome, .. },
    } = run(
        KernelConnectionClass::Terminal,
        &id,
        vec!["/bin/sh", "-c", "echo ran; exit 7"],
    )
    .await
    .unwrap()
    else {
        panic!("owner run failed")
    };
    assert_eq!(
        serde_json::to_value(&outcome).unwrap(),
        json!({"status": "exited", "exit_code": 7, "stdout": "ran\n",
            "stderr": format!("typed [vault:{id}]\n"), "machine": machine(&f),
            "ran_as": "root", "truncated": false})
    );
    // The Vault's Activity shows the owner's use.
    let LocalDaemonResponse::OwnerVault {
        result: OwnerVaultResult::Activity { events, .. },
    } = owner(
        &f,
        KernelConnectionClass::Terminal,
        OwnerVaultRequest::Activity { id: id.clone() },
    )
    .await
    .unwrap()
    else {
        panic!("no activity")
    };
    assert!(events
        .iter()
        .any(|e| e.event == format!("Used by owner for sudo on {}", machine(&f))));
    assert!(!events.iter().any(|e| e.event.contains(SECRET)));
    // An agent's connection is not the owner's client: refused, nothing runs.
    let marker = workspace(&f).join("must-not-run");
    let marker_text = marker.display().to_string();
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        let refused = run(class, &id, vec!["/usr/bin/touch", &marker_text])
            .await
            .unwrap_err();
        assert!(!refused.contains(SECRET), "{refused}");
    }
    assert!(!marker.exists());
    // A wrong password is the same refusal as for an agent.
    let wrong = owner_entry(&f, OTHER).await;
    let refused = run(KernelConnectionClass::Terminal, &wrong, vec!["/bin/true"])
        .await
        .unwrap_err();
    assert!(refused.contains("wrong_password"), "{refused}");
    for value in [SECRET, OTHER] {
        assert!(!refused.contains(value), "{refused}");
    }
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_privileged_run_cut_inside_the_password_returns_no_start_of_it() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    with_fake_sudo(&f, SECRET);
    let handle = sudo_entry(&f, "cut", SECRET, &machine(&f)).await;
    // The fake sudo writes "typed <password>\n" first; stderr is collected up to
    // 1 MiB and 12 bytes of the password the command prints fall before that limit.
    let typed = "typed \n".len() + SECRET.len();
    let before = (1 << 20) - 12 - typed;
    let (start, end) = SECRET.split_at(10);
    let script = format!(
        "head -c {before} /dev/zero | tr '\\0' x >&2; printf '%s%s' '{start}' '{end}' >&2; echo more >&2; exit 5"
    );
    let used = call(
        &f,
        RUN,
        json!({"credential_id": handle, "argv": ["/bin/sh", "-c", script]}),
    )
    .await
    .unwrap();
    assert_eq!(used["exit_code"], 5);
    assert_eq!(used["truncated"], true);
    let stderr = used["stderr"].as_str().unwrap();
    assert!(stderr.ends_with("xxx"), "{}", &stderr[stderr.len() - 40..]);
    assert!(!used.to_string().contains(&SECRET[..6]));
    let turn = f.run.session_id().to_string();
    let session = serde_json::to_string(&f.state.owned.session_snapshot(&turn).unwrap()).unwrap();
    assert!(!session.contains(&SECRET[..6]));
    f.state.shutdown_cleanup().await.unwrap();
}

// Row 575 / D4-P5: the shell CLI has exactly the tool's run authority.
#[tokio::test]
async fn privileged_cli_uses_its_bound_agent_run_and_keeps_other_vault_actions_owner_only() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let _dir = with_fake_sudo(&f, SECRET);
    let handle = sudo_entry(&f, "sudo", SECRET, &machine(&f)).await;
    use crate::local::{
        KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse, OwnerVaultRequest,
        OwnerVaultResult,
    };
    for (request, allowed) in [
        (
            OwnerVaultRequest::RunPrivileged {
                id: handle.clone(),
                argv: vec!["/bin/echo".into(), "cli-ran".into()],
                machine: None,
                timeout_seconds: None,
            },
            true,
        ),
        (OwnerVaultRequest::Reveal { id: handle.clone() }, false),
        (OwnerVaultRequest::Delete { id: handle.clone() }, false),
    ] {
        let request = LocalDaemonRequest::OwnerVault(request);
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "cli-sudo", None, None, &request,
        );
        command.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
        command.caller.metaagent_id = f.run.agent_instance_id().map(str::to_owned);
        command.provider_run_id = Some(f.run.id().to_owned());
        let result = f.router.dispatch(command.clone(), request.clone()).await;
        if allowed {
            let LocalDaemonResponse::OwnerVault {
                result: OwnerVaultResult::PrivilegedRun { outcome, .. },
            } = result.unwrap()
            else {
                panic!("expected privileged result")
            };
            assert_eq!(outcome.stdout, "cli-ran\n");
            assert_eq!(outcome.exit_code, Some(0));
            assert!(!outcome.stderr.contains(SECRET));
            let mut named = request.clone();
            if let LocalDaemonRequest::OwnerVault(OwnerVaultRequest::RunPrivileged { id, .. }) =
                &mut named
            {
                *id = "sudo".into();
            }
            assert!(
                f.router.dispatch(command.clone(), named).await.is_ok(),
                "a unique Vault name uses the same operation"
            );
            for foreign in [false, true] {
                let mut mismatched = command.clone();
                if foreign {
                    mismatched.caller.user_id = Some("another-owner".into());
                } else {
                    mismatched.caller.metaagent_id = Some("another-agent".into());
                }
                assert!(
                    f.router
                        .dispatch(mismatched, request.clone())
                        .await
                        .is_err(),
                    "the CLI must match its provider run's agent and owner"
                );
            }
            command.provider_run_id = None;
            assert!(
                f.router.dispatch(command, request).await.is_err(),
                "no run cannot elevate"
            );
        } else {
            assert!(result.is_err(), "other Vault actions stay owner-only");
        }
    }
}

#[tokio::test]
async fn cross_machine_privileged_run_names_target_vault_and_room_homed_there_across_all_surfaces()
{
    use crate::local::{KernelConnectionClass, LocalDaemonRequest, OwnerVaultRequest};
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let dir = with_fake_sudo(&f, SECRET);
    let own = machine(&f);
    let target = "machine-remote-nelpx";

    let assert_guidance = |surface: &str, refused: &str| {
        assert!(
            refused.contains("machine_unknown"),
            "{surface}: missing machine_unknown: {refused}"
        );
        assert!(
            refused.contains(&own),
            "{surface}: missing own kernel id {own}: {refused}"
        );
        assert!(
            refused.contains(&format!("{target}'s Vault")),
            "{surface}: must name {target}'s Vault: {refused}"
        );
        assert!(
            refused.contains(&format!("Room homed on {target}")),
            "{surface}: must direct caller to a Room homed on {target}: {refused}"
        );
    };

    // 1. Agent MCP tool `chariox.privileged.run`
    let tool_refused = call(
        &f,
        RUN,
        json!({
            "credential_id": "sweepd-no-such-entry",
            "argv": ["/bin/true"],
            "machine": target,
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert_guidance("chariox.privileged.run", &tool_refused);

    // 2. Agent CLI `chariox privileged run --entry ... --machine <other> -- true`
    let cli_request = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::RunPrivileged {
        id: "sweepd-no-such-entry".into(),
        argv: vec!["/bin/true".into()],
        machine: Some(target.into()),
        timeout_seconds: None,
    });
    let mut cli_command = crate::runtime::command::KernelCommand::from_local_request(
        "cli-cross-machine",
        None,
        None,
        &cli_request,
    );
    cli_command.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    cli_command.caller.metaagent_id = f.run.agent_instance_id().map(str::to_owned);
    cli_command.provider_run_id = Some(f.run.id().to_owned());
    let agent_cli_refused = f
        .router
        .dispatch(cli_command.clone(), cli_request)
        .await
        .unwrap_err()
        .to_string();
    assert_guidance("agent CLI privileged run", &agent_cli_refused);

    // 3. Owner local client `OwnerVaultRequest::RunPrivileged`
    let owner_refused = owner(
        &f,
        KernelConnectionClass::Terminal,
        OwnerVaultRequest::RunPrivileged {
            id: "sweepd-no-such-entry".into(),
            argv: vec!["/bin/true".into()],
            machine: Some(target.into()),
            timeout_seconds: None,
        },
    )
    .await
    .unwrap_err();
    assert_guidance("owner privileged run", &owner_refused);

    // Control: same machine (None, "this", or own daemon id) reaches credential lookup cleanly.
    for same_machine in [None, Some("this".to_string()), Some(own.clone())] {
        let control_request = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::RunPrivileged {
            id: "sweepd-no-such-entry".into(),
            argv: vec!["/bin/true".into()],
            machine: same_machine.clone(),
            timeout_seconds: None,
        });
        let control_err = f
            .router
            .dispatch(cli_command.clone(), control_request)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            control_err.contains("unknown credential `sweepd-no-such-entry`"),
            "machine={same_machine:?}: expected unknown credential, got {control_err}"
        );
        assert!(
            !control_err.contains("machine_unknown"),
            "machine={same_machine:?}: unexpected machine_unknown: {control_err}"
        );
    }

    assert!(!dir.join("argv").exists());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_privileged_run_in_restricted_mode_explains_mode_and_next_step_and_runs_nothing() {
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel, ProviderWriteAccessMode};
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let dir = with_fake_sudo(&f, SECRET);
    let handle = sudo_entry(&f, "mode-refusal", SECRET, &machine(&f)).await;
    let marker = workspace(&f).join("must-not-run-in-restricted-mode");

    let cases = [
        (
            AgentExecutionMode::Build,
            ProviderWriteAccessMode::WorkspaceLiveSyncTracked,
            false,
            "tracked mode",
            "/config set providers.workspace_live_sync off",
        ),
        (
            AgentExecutionMode::Build,
            ProviderWriteAccessMode::WorkspaceLiveSyncManaged,
            false,
            "managed mode",
            "/config set providers.workspace_live_sync off",
        ),
        (
            AgentExecutionMode::Plan,
            ProviderWriteAccessMode::Unrestricted,
            false,
            "Plan mode",
            "Build mode",
        ),
        (
            AgentExecutionMode::Build,
            ProviderWriteAccessMode::Unrestricted,
            true,
            "active Build turn",
            "unrestricted Build access",
        ),
    ];

    for (mode, write_access, ended, state_hint, action_hint) in cases {
        let mut snapshot = serde_json::to_value(&f.run).unwrap();
        snapshot["write_access_mode"] = serde_json::to_value(write_access).unwrap();
        if ended {
            snapshot["state"] =
                serde_json::to_value(crate::provider::ProviderRunState::Parked).unwrap();
        }
        let run: crate::provider::RuntimeProviderRun = serde_json::from_value(snapshot).unwrap();
        f.app.lock().await.providers_mut().insert_run_for_test(run);
        f.state
            .owned
            .provider_store
            .update_run_execution_config(f.run.id(), mode, AgentPermissionLevel::Yolo)
            .unwrap();

        let refused = call(
            &f,
            RUN,
            json!({"credential_id": handle, "argv": ["/usr/bin/touch", marker]}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            refused.contains("This Room cannot run a privileged command")
                && refused.contains("unrestricted Build access"),
            "missing plain privileged refusal: {refused}"
        );
        assert!(
            refused.contains(state_hint) && refused.contains(action_hint),
            "expected state ({state_hint}) and action ({action_hint}): {refused}"
        );
        for forbidden in [
            "watched processes",
            "unrestricted build run",
            "workspace_live_sync_mode",
            "workspace sync off",
            "/workspace sync",
            "config workspace-live-sync",
        ] {
            assert!(
                !refused.contains(forbidden),
                "internal or discontinued wording `{forbidden}` leaked: {refused}"
            );
        }
        assert!(
            !marker.exists(),
            "command must not run in {mode:?}/{write_access:?}"
        );
        assert!(
            !dir.join("argv").exists(),
            "sudo must not be invoked in {mode:?}/{write_access:?}"
        );
    }

    // Restoring unrestricted Build access lets the same privileged command run.
    let mut snapshot = serde_json::to_value(&f.run).unwrap();
    snapshot["write_access_mode"] =
        serde_json::to_value(ProviderWriteAccessMode::Unrestricted).unwrap();
    let run: crate::provider::RuntimeProviderRun = serde_json::from_value(snapshot).unwrap();
    f.app.lock().await.providers_mut().insert_run_for_test(run);
    f.state
        .owned
        .provider_store
        .update_run_execution_config(
            f.run.id(),
            AgentExecutionMode::Build,
            AgentPermissionLevel::Yolo,
        )
        .unwrap();
    let ok = call(
        &f,
        RUN,
        json!({"credential_id": handle, "argv": ["/bin/echo", "allowed"]}),
    )
    .await
    .unwrap();
    assert_eq!(ok["stdout"], "allowed\n");
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn privileged_run_refuses_non_machine_login_kinds_including_command_stdin() {
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    use crate::local::{
        KernelConnectionClass, LocalDaemonResponse, OwnerVaultRequest, OwnerVaultResult,
        VaultPassphrase,
    };
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let dir = with_fake_sudo(&f, SECRET);
    let own = machine(&f);
    let legacy_origin = format!("https://{}.machine.chariox.invalid", own.to_lowercase());
    let file_path = workspace(&f).join("secret.env").display().to_string();

    let non_machine_entries = [
        (
            "Command secret",
            VaultUseTarget::CommandStdin {
                origin: legacy_origin,
            },
        ),
        (
            "Command secret",
            VaultUseTarget::CommandEnvironment {
                name: "SUDO_PW".into(),
                origin: "https://example.com".into(),
            },
        ),
        (
            "Password",
            VaultUseTarget::site("https://example.com").unwrap(),
        ),
        (
            "API key",
            VaultUseTarget::site("https://api.example.com").unwrap(),
        ),
        ("File secret", VaultUseTarget::File { path: file_path }),
    ];

    for (index, (kind, target)) in non_machine_entries.into_iter().enumerate() {
        let created = owner(
            &f,
            KernelConnectionClass::Terminal,
            OwnerVaultRequest::Create {
                name: format!("non-machine-{index}"),
                kind: kind.into(),
                use_binding: VaultUseBinding {
                    target,
                    value_kind: VaultValueKind::Secret,
                    extra_targets: Vec::new(),
                },
                value: VaultPassphrase::new(SECRET),
            },
        )
        .await
        .unwrap();
        let LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } = created
        else {
            panic!("creation failed")
        };

        let agent_refused = call(&f, RUN, json!({"credential_id": id, "argv": ["/bin/true"]}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            agent_refused.contains("entry_wrong_machine")
                && agent_refused.contains("Machine login")
                && agent_refused.contains(&own),
            "{kind}: {agent_refused}"
        );
        assert!(!agent_refused.contains(SECRET));

        let owner_refused = owner(
            &f,
            KernelConnectionClass::Terminal,
            OwnerVaultRequest::RunPrivileged {
                id,
                argv: vec!["/bin/true".into()],
                machine: None,
                timeout_seconds: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            owner_refused.contains("entry_wrong_machine")
                && owner_refused.contains("Machine login")
                && owner_refused.contains(&own),
            "{kind} (owner): {owner_refused}"
        );
    }
    assert!(!dir.join("argv").exists());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn machine_login_is_refused_by_other_vault_tools_and_kind_conversions_but_retargets_in_place()
{
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    use crate::local::{KernelConnectionClass, OwnerVaultRequest};
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    with_fake_sudo(&f, SECRET);
    let own = machine(&f);
    let handle = sudo_entry(&f, "my-machine-sudo", SECRET, &own).await;

    // 1. Refused by chariox.vault.use_env (both env and stdin), without suggesting a Kind change.
    for args in [
        json!({"origin": "https://example.com", "argv": ["/usr/bin/env"], "env": {"PW": handle}}),
        json!({"origin": "https://example.com", "argv": ["/bin/cat"], "stdin": handle}),
    ] {
        let refused = call(&f, USE_ENV, args).await.unwrap_err().to_string();
        assert!(!refused.contains(SECRET), "{refused}");
        assert!(
            !refused.contains("change Kind to"),
            "must never suggest converting Machine login: {refused}"
        );
    }

    // 2. Refused by chariox.vault.copy_for_use (both as source AND as destination).
    let copy_from_refused = call(
        &f,
        COPY_FOR_USE,
        json!({
            "request_id": "copy-machine-login-src",
            "from": handle,
            "use_binding": {"target": {"kind": "site", "origin": "https://api.example.com"}}
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        copy_from_refused.contains("Machine login")
            && copy_from_refused.contains("cannot be copied"),
        "{copy_from_refused}"
    );
    assert!(!copy_from_refused.contains(SECRET));

    let ordinary = call(
        &f,
        CAPTURE,
        json!({
            "request_id": "cap-ordinary",
            "host": "api.example.com",
            "label": "ordinary",
            "argv": ["/bin/sh", "-c", "printf 'ordinary-token\\n'"],
            "extract": {"kind": "stdout"},
            "use_binding": {"target": {"kind": "command_stdin", "origin": "https://api.example.com"}}
        }),
    )
    .await
    .unwrap()["credential_id"]
        .as_str()
        .unwrap()
        .to_string();
    let copy_to_refused = call(
        &f,
        COPY_FOR_USE,
        json!({
            "request_id": "copy-machine-login-dst",
            "from": ordinary,
            "use_binding": {"target": {"kind": "machine_login", "kernel_id": own}}
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        copy_to_refused.contains("Machine login"),
        "{copy_to_refused}"
    );

    // 3. Refused by chariox.http_request_with_credential and chariox.vault.write_file.
    let http_refused = call(
        &f,
        HTTP,
        json!({"credential_id": handle, "url": "https://example.com", "timeout_ms": 5000}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(!http_refused.contains(SECRET), "{http_refused}");
    assert!(
        !http_refused.contains("change Kind to"),
        "must never suggest converting Machine login: {http_refused}"
    );

    let file_refused = call(
        &f,
        WRITE_FILE,
        json!({"path": "out.env", "template": "PW={{PW}}\n", "values": {"PW": handle}}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(!file_refused.contains(SECRET), "{file_refused}");
    assert!(
        !file_refused.contains("change Kind to"),
        "must never suggest converting Machine login: {file_refused}"
    );

    // 4. Agents cannot create Machine login via capture_command or vault.generate.
    assert!(call(
        &f,
        CAPTURE,
        json!({
            "request_id": "cap-machine-login",
            "host": "example.com",
            "argv": ["/bin/sh", "-c", "printf 'secret\\n'"],
            "use_binding": {"target": {"kind": "machine_login", "kernel_id": own}}
        }),
    )
    .await
    .is_err());
    assert!(call(
        &f,
        GENERATE,
        json!({
            "request_id": "gen-machine-login",
            "use_binding": {"target": {"kind": "machine_login", "kernel_id": own}}
        }),
    )
    .await
    .is_err());

    // 5. Owner Kind conversions to/from Machine login are refused.
    let convert_out = owner(
        &f,
        KernelConnectionClass::Terminal,
        OwnerVaultRequest::Update {
            id: handle.clone(),
            kind: "Command secret".into(),
            use_binding: VaultUseBinding {
                target: VaultUseTarget::CommandStdin {
                    origin: "https://example.com".into(),
                },
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
        },
    )
    .await
    .unwrap_err();
    assert!(
        convert_out.contains("A Machine login password is only for sudo on its machine"),
        "{convert_out}"
    );

    // 6. Owner Update CAN retarget kernel_id in place, immediately switching which machine it serves.
    owner(
        &f,
        KernelConnectionClass::Terminal,
        OwnerVaultRequest::Update {
            id: handle.clone(),
            kind: "Machine login".into(),
            use_binding: VaultUseBinding {
                target: VaultUseTarget::MachineLogin {
                    kernel_id: "other-kernel-2".into(),
                },
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
        },
    )
    .await
    .unwrap();
    let refused_after_retarget = call(
        &f,
        RUN,
        json!({"credential_id": handle, "argv": ["/bin/true"]}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refused_after_retarget.contains("entry_wrong_machine"),
        "{refused_after_retarget}"
    );

    // Retarget back to this kernel -> privileged.run succeeds again with the same saved password!
    owner(
        &f,
        KernelConnectionClass::Terminal,
        OwnerVaultRequest::Update {
            id: handle.clone(),
            kind: "Machine login".into(),
            use_binding: VaultUseBinding {
                target: VaultUseTarget::MachineLogin {
                    kernel_id: own.clone(),
                },
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
        },
    )
    .await
    .unwrap();
    let ran = call(
        &f,
        RUN,
        json!({"credential_id": handle, "argv": ["/bin/echo", "retargeted-ok"]}),
    )
    .await
    .unwrap();
    assert_eq!(ran["stdout"], "retargeted-ok\n");
    assert_eq!(ran["exit_code"], 0);
    f.state.shutdown_cleanup().await.unwrap();
}
