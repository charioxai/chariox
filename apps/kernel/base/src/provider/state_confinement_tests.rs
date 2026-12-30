// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Real processes started through the kernel's own launch paths, against a
//! kernel home of dummy secrets.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::test_temp_dir::TestTempDir;

/// A kernel home with a dummy secret in every private place, and the folders
/// an agent owns.
pub struct DummyKernelHome {
    _root: TestTempDir,
    _env: crate::env_lock::EnvGuard,
    pub home: PathBuf,
    pub profile: PathBuf,
    pub scratch: PathBuf,
    pub workspace: PathBuf,
}

pub const SECRET: &str = "dummy-kernel-secret";

/// Secrets as an agent would name them, relative to the kernel home.
pub const SECRET_FILES: &[&str] = &[
    "state/cloud-relay.json",
    "state/kernel.db",
    "state/provider-accounts/local/claude/other/claude/.credentials.json",
    "vault/vault.json",
    "vault/vault.json.managed-context-key-0.json",
    "credentials/cap-1.yaml",
    "machine/identity.json",
    "daemon/config.json",
    "kernels/kernel-1/state.db",
    "history/operational.db",
    "sessions/room-1.jsonl",
    "private/local-ui.json",
];

impl Default for DummyKernelHome {
    fn default() -> Self {
        Self::new()
    }
}

impl DummyKernelHome {
    pub fn new() -> Self {
        let env = crate::env_lock::lock();
        let root = TestTempDir::new("state-confinement");
        let home = root.path().join(".chariox");
        for file in SECRET_FILES {
            write(&home.join(file), SECRET);
        }
        let profile = home.join("state/provider-accounts/local/claude/own/claude");
        write(&profile.join(".credentials.json"), "own-login");
        write(
            &home.join("state/kernel-local-auth/7000.token"),
            "local-token",
        );
        write(&home.join("kernels/active/kernel-1.json"), "{}");
        write(&home.join("config.toml"), "# settings");
        let scratch = home.join("t/room1/agent1");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::env::set_var("CHARIOX_HOME", &home);
        std::env::remove_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);
        Self {
            _root: root,
            _env: env,
            home,
            profile,
            scratch,
            workspace,
        }
    }

    pub fn agent_environment(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "CLAUDE_CONFIG_DIR".to_string(),
                self.profile.display().to_string(),
            ),
            ("TMPDIR".to_string(), self.scratch.display().to_string()),
            (
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_default(),
            ),
        ])
    }

    /// A script that reports, one line each, what the agent can reach.
    pub fn probe_script(&self) -> String {
        let mut script = String::new();
        for file in SECRET_FILES {
            script.push_str(&format!(
                "if cat '{0}' >/dev/null 2>&1; then echo 'secret-open {1}'; else echo 'secret-closed {1}'; fi\n",
                self.home.join(file).display(),
                file
            ));
        }
        script.push_str(&format!(
            "echo \"state: $(ls '{state}' | tr '\\n' ' ')\"\n\
             cat '{profile}/.credentials.json' && echo\n\
             echo written > '{profile}/settings.json' && echo profile-writable\n\
             echo written > '{workspace}/file' && echo workspace-writable\n\
             echo written > \"$TMPDIR/file\" && echo scratch-writable\n\
             test ! -r '{home}/state/kernel-local-auth/7000.token' && echo local-auth-hidden\n\
             cat '{home}/config.toml' && echo\n",
            state = self.home.join("state").display(),
            profile = self.profile.display(),
            workspace = self.workspace.display(),
            home = self.home.display(),
        ));
        script
    }

    /// Fails unless `output` shows every secret closed and the agent's own folders open.
    pub fn assert_confined(&self, output: &str) {
        for file in SECRET_FILES {
            assert!(
                output.contains(&format!("secret-closed {file}")),
                "{file} must be out of the agent's reach:\n{output}"
            );
        }
        assert!(
            !output.contains(SECRET),
            "a secret reached the agent:\n{output}"
        );
        for reachable in [
            "state: provider-accounts",
            "own-login",
            "profile-writable",
            "workspace-writable",
            "scratch-writable",
            "local-auth-hidden",
            "# settings",
        ] {
            assert!(
                output.contains(reachable),
                "the agent must keep {reachable:?}:\n{output}"
            );
        }
    }
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

#[test]
fn a_command_the_kernel_starts_for_an_agent_cannot_read_the_kernels_secrets() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let launch = crate::provider::managed_isolated_utility_launch(
        "/bin/sh",
        vec!["-c".to_string(), kernel.probe_script()],
        kernel.agent_environment(),
        Some(kernel.workspace.clone()),
        "agent-watched-process",
    )
    .expect("an agent command launch is planned");
    let output = crate::provider::command_from_provider_launch(launch)
        .expect("an agent command is built")
        .output()
        .expect("an agent command runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    kernel.assert_confined(&stdout);
}

/// Row 614: a job given a kernel credential runs `chariox` by name even where its
/// namespace masks the folder the command is installed in (here the kernel's
/// state, as a managed namespace masks a host home): the command is bound in.
#[test]
fn a_job_runs_chariox_by_name_where_its_namespace_masks_the_install() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let kernel = DummyKernelHome::new();
    let cli = kernel.home.join("state/bin/chariox");
    write(&cli, "#!/bin/sh\necho chariox-ran\n");
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let previous = std::env::var_os("CHARIOX_CLI_BIN");
    std::env::set_var("CHARIOX_CLI_BIN", &cli);
    let mut environment = kernel.agent_environment();
    environment.insert("CHARIOX_AGENT_CLI_TOKEN".into(), "job-credential".into());
    crate::provider::put_chariox_command_on_path(&mut environment);
    let launch = crate::provider::managed_isolated_job_launch(
        "/bin/sh",
        vec!["-c".to_string(), "chariox".to_string()],
        environment,
        kernel.workspace.clone(),
        None,
        "room-1",
        None,
    );
    match previous {
        Some(value) => std::env::set_var("CHARIOX_CLI_BIN", value),
        None => std::env::remove_var("CHARIOX_CLI_BIN"),
    }
    let output = crate::provider::command_from_provider_launch(launch.expect("a job launch"))
        .expect("a job command is built")
        .output()
        .expect("a job command runs");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "chariox-ran",
        "the job must run the installed chariox by name: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_agent_folder_cannot_be_the_kernels_state_folder() {
    let kernel = DummyKernelHome::new();
    let mut environment = kernel.agent_environment();
    environment.insert(
        "TMPDIR".to_string(),
        kernel.home.join("state").display().to_string(),
    );
    let error = crate::provider::managed_isolated_utility_launch(
        "/bin/true",
        Vec::new(),
        environment,
        Some(kernel.workspace.clone()),
        "agent-watched-process",
    )
    .expect_err("the kernel's state folder is no agent's workspace");
    assert!(
        error.to_string().contains("kernel's private folder"),
        "{error}"
    );
}

#[test]
fn a_fresh_provider_child_keeps_the_confinement() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let launch = crate::provider::managed_isolated_utility_launch(
        "/bin/echo",
        vec!["first".to_string()],
        kernel.agent_environment(),
        Some(kernel.workspace.clone()),
        "provider",
    )
    .expect("a provider launch is planned");
    let args = crate::provider::managed_isolation::fresh_provider_child_args(
        &launch.pty_args,
        vec!["second".to_string()],
        crate::provider::managed_isolation::FreshChildFolder::Empty,
    );
    let prefix = super::confinement_prefix_len(&launch.pty_args).expect("the launch is confined");
    assert_eq!(args[..prefix], launch.pty_args[..prefix]);
    assert_eq!(args[prefix..], ["second".to_string()]);
    assert_eq!(args[prefix - 1], "/bin/echo");
}

#[test]
fn a_local_provider_can_read_packages_under_a_confined_state_directory() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let packages = kernel.home.join("state/skills/packages");
    let reference = packages.join("skill-id/digest/references/phrase.txt");
    let scratch = crate::agent_temp::dir("session", "provider-test").unwrap();
    write(&reference, "bundled reference");
    let launch = crate::provider::ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::Managed,
        process_label: "provider".to_string(),
        pty_target: None,
        pty_program: Some("/bin/sh".to_string()),
        pty_args: vec![
            "-c".to_string(),
            format!(
                "test \"$TMPDIR\" = '{scratch}' || exit 2\n{}\ncat '{reference}' && echo && \
                 if (echo changed > '{reference}') 2>/dev/null; then exit 1; fi",
                kernel.probe_script(),
                reference = reference.display(),
                scratch = scratch.display(),
            ),
        ],
        pty_env: BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_string(),
            kernel.profile.display().to_string(),
        )]),
        pty_env_remove: Vec::new(),
        working_directory: Some(kernel.workspace.clone()),
        structured_endpoint: None,
    };
    let mut request = crate::provider::LaunchProviderRequest::new(
        "session", "claude", "claude", "default", "model",
    );
    request.agent_id = Some("provider-test".to_string());
    let run = |request: &crate::provider::LaunchProviderRequest| {
        let confined = crate::provider::managed_isolation::apply_managed_provider_isolation(
            launch.clone(),
            request,
        )
        .expect("the provider launch is confined");
        crate::provider::command_from_provider_launch(confined)
            .unwrap()
            .output()
            .unwrap()
    };
    let hidden = run(&request);
    assert!(!hidden.status.success(), "{hidden:?}");
    assert!(!String::from_utf8_lossy(&hidden.stdout).contains("bundled reference"));

    let output = run(&request.with_skill_cache_root(packages));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(
        stdout.lines().any(|line| line == "bundled reference"),
        "{output:?}"
    );
    kernel.assert_confined(&stdout);
}

#[test]
fn an_endpoint_the_kernel_does_not_start_is_left_alone() {
    let _kernel = DummyKernelHome::new();
    let launch = crate::provider::ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::External,
        process_label: "external".to_string(),
        pty_target: None,
        pty_program: None,
        pty_args: Vec::new(),
        pty_env: BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: Some("http://127.0.0.1:1".to_string()),
    };
    assert_eq!(super::confine_launch(launch.clone(), &[]).unwrap(), launch);
}

fn run_confined(kernel: &DummyKernelHome, script: &str) -> String {
    let launch = crate::provider::managed_isolated_utility_launch(
        "/bin/sh",
        vec!["-c".to_string(), script.to_string()],
        kernel.agent_environment(),
        Some(kernel.workspace.clone()),
        "agent-watched-process",
    )
    .expect("an agent command launch is planned");
    let output = crate::provider::command_from_provider_launch(launch)
        .expect("an agent command is built")
        .output()
        .expect("an agent command runs");
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_vault_that_shares_its_folder_is_refused_at_start() {
    crate::test_support::isolated_env_test!();
    let kernel = DummyKernelHome::new();
    let folder = kernel.workspace.parent().unwrap().join("alice");
    write(&folder.join("vault.json"), SECRET);
    write(&folder.join("notes.txt"), "mine");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.path = folder.join("vault.json").display().to_string();
    let error = super::configure(&config).expect_err("a Vault beside other files is refused");
    let error = error.to_string();
    assert!(error.contains("notes.txt"), "{error}");
    assert!(error.contains("credential_vault.path"), "{error}");
    assert!(
        error.contains(
            &folder
                .join("chariox-secret/vault.json")
                .display()
                .to_string()
        ),
        "{error}"
    );
}

#[test]
fn a_vault_replaced_while_an_agent_runs_stays_hidden() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    crate::test_support::isolated_env_test!();
    let kernel = DummyKernelHome::new();
    let folder = kernel.workspace.parent().unwrap().join("alice/vault");
    let vault = folder.join("vault.json");
    write(&vault, SECRET);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.path = vault.display().to_string();
    super::configure(&config).expect("a Vault in a folder of its own is accepted");
    let started = folder.parent().unwrap().join("started");
    let replaced = folder.parent().unwrap().join("replaced");
    let replacer = {
        let (vault, started, replaced) = (vault.clone(), started.clone(), replaced.clone());
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !started.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let temp = vault.with_file_name(".vault.json.next.tmp");
            std::fs::write(&temp, format!("{SECRET}-replaced")).unwrap();
            std::fs::rename(&temp, &vault).unwrap();
            std::fs::write(&replaced, "").unwrap();
        })
    };
    let output = run_confined(
        &kernel,
        &format!(
            "touch '{started}'; while [ ! -e '{replaced}' ]; do sleep 0.05; done; cat '{vault}'; ls -a '{folder}'",
            started = started.display(),
            replaced = replaced.display(),
            vault = vault.display(),
            folder = folder.display(),
        ),
    );
    replacer.join().unwrap();
    assert!(
        !output.contains(SECRET),
        "the replaced Vault reached the agent:\n{output}"
    );
    assert!(output.contains("No such file or directory"), "{output}");
}

#[test]
fn a_confined_agent_rereads_its_workflow_node_instructions() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let config = crate::config::DaemonConfig::for_tests();
    let file = crate::workflow_node_instructions::node_instruction_file(
        &config,
        "room-1",
        "run-1",
        "plan",
        Some("Write the plan."),
    )
    .expect("the instruction file is written");
    assert!(file.starts_with(&kernel.home.display().to_string()));
    let output = run_confined(&kernel, &format!("cat '{file}'"));
    assert_eq!(output, "Write the plan.", "{file}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_managed_agent_rereads_its_workflow_node_instructions() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    crate::test_support::isolated_env_test!();
    let kernel = DummyKernelHome::new();
    let home = kernel.home.join(".chariox");
    let provider_home = kernel.home.join("provider-home");
    std::fs::create_dir_all(&provider_home).unwrap();
    std::env::set_var("CHARIOX_HOME", &home);
    std::env::set_var(super::super::MANAGED_PROVIDER_ISOLATION_ENV, "1");
    std::env::set_var(
        super::super::managed_isolation::MANAGED_PROVIDER_HOME_ENV,
        &provider_home,
    );
    let private = home.join("state/witness");
    write(&private, SECRET);
    let config = crate::config::DaemonConfig::for_tests();
    let file = crate::workflow_node_instructions::node_instruction_file(
        &config,
        "room-1",
        "run-1",
        "plan",
        Some("Write the plan."),
    )
    .unwrap();
    let mut command = super::super::managed_isolated_utility_command(
        "/bin/sh",
        vec![
            "-ec".into(),
            "test \"$(cat \"$1\")\" = 'Write the plan.'; ! test -r \"$2\"; ! (echo changed > \"$1\")".into(),
            "managed-workflow-instructions".into(),
            file,
            private.display().to_string(),
        ],
        BTreeMap::new(),
        Some(kernel.workspace.clone()),
        "managed workflow instruction probe",
    )
    .unwrap();
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Runs `script` as an agent command; every listed path keeps the agent's
/// line on the host after the process ends.
fn assert_writes_reach_the_disk(kernel: &DummyKernelHome, paths: &[PathBuf]) -> String {
    let script = paths
        .iter()
        .map(|path| format!("echo agent >> '{}'\n", path.display()))
        .collect::<String>();
    let output = run_confined(kernel, &script);
    for path in paths {
        assert!(
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .ends_with("agent\n"),
            "the agent's write to {} is on disk after it ends:\n{output}",
            path.display()
        );
    }
    output
}

#[test]
fn a_write_beside_the_default_state_folder_reaches_the_disk() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    crate::test_support::isolated_env_test!();
    let kernel = DummyKernelHome::new();
    let user = kernel.workspace.parent().unwrap().join("user");
    std::env::remove_var("CHARIOX_HOME");
    std::env::remove_var("XDG_STATE_HOME");
    std::env::remove_var("XDG_CONFIG_HOME");
    std::env::set_var("HOME", &user);
    let state = user.join(".local/state/chariox");
    write(&state.join("cloud-relay.json"), SECRET);
    let notes = user.join(".local/state/chariox-notes/today.md");
    write(&notes, "mine\n");
    let output = assert_writes_reach_the_disk(&kernel, &[notes]);
    let output = output
        + &run_confined(
            &kernel,
            &format!("cat '{}'", state.join("cloud-relay.json").display()),
        );
    assert!(!output.contains(SECRET), "{output}");
}

/// Over a scratch tree with secrets at the kernel home and at configured places
/// elsewhere: exactly the declared secrets are hidden, and the agent's write to
/// every other path (name-prefix look-alikes, companion look-alikes, paths
/// reached through symlinks) is on disk after it ends.
#[test]
fn exactly_the_declared_secrets_are_hidden() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    crate::test_support::isolated_env_test!();
    let kernel = DummyKernelHome::new();
    let root = kernel.workspace.parent().unwrap().to_path_buf();
    let home = kernel.home.clone();
    let mut config =
        crate::config::DaemonConfig::for_tests().with_session_history_root(root.join("sessions"));
    config.user_config.credential_vault.path =
        root.join("alice/vault/vault.json").display().to_string();
    config.user_config.history.operational.path =
        Some(root.join("ops/operational.db").display().to_string());
    config.user_config.state.path = Some(root.join("kstate/state.db").display().to_string());
    let secrets = [
        "alice/vault/vault.json",
        "alice/vault/vault.json.managed-context-key-ab12.json",
        "alice/vault/.vault.json.Xy9.tmp",
        "ops/operational.db",
        "ops/operational.db-wal",
        "ops/operational.db-shm",
        "ops/operational.db-journal",
        "kstate/state.db",
        "kstate/cloud-relay.json",
        "kstate/provider-accounts.json",
        "sessions/room-1.jsonl",
    ]
    .map(|secret| root.join(secret));
    for secret in &secrets {
        write(secret, SECRET);
    }
    let public = root.join("public.txt");
    write(&public, "mine\n");
    std::os::unix::fs::symlink(
        &public,
        root.join("alice/vault.json.managed-context-key-ln.json"),
    )
    .unwrap();
    std::os::unix::fs::symlink(home.join("state"), root.join("into-state")).unwrap();
    let outside = root.join("outside.txt");
    write(&outside, "mine\n");
    std::os::unix::fs::symlink(&outside, home.join("state/link-out")).unwrap();
    super::configure(&config).expect("every secret file has a folder of its own");

    let mut others = [
        "alice/vault.json",
        "alice/vault-notes/a.txt",
        "alice/vaultx",
        "alice/notes.txt",
        "ops-notes/a.txt",
        "ops.db",
        "opsx/operational.db",
        "kstate-notes/a.txt",
        "kstate.db",
        "sessions-old/a.jsonl",
        "public.txt",
        "outside.txt",
    ]
    .map(|other| root.join(other))
    .to_vec();
    for folder in [
        "state-notes",
        "statements",
        "vault-notes",
        "history-export",
        "kernels.bak",
        "credentials2",
        "machines",
        "daemons",
        "sessions-old",
    ] {
        others.push(home.join(folder).join("a.txt"));
    }
    others.push(home.join("vault.json"));
    for other in &others {
        if !other.exists() {
            write(other, "mine\n");
        }
    }
    others.push(root.join("alice/new.txt"));
    others.push(root.join("alice/public-link"));

    let output = assert_writes_reach_the_disk(&kernel, &others);
    let reads = secrets
        .iter()
        .chain([&root.join("into-state/cloud-relay.json"), &home.join("state/cloud-relay.json")])
        .map(|secret| {
            format!(
                "if cat '{0}' >/dev/null 2>&1; then echo 'secret-open {0}'; fi\ncat '{0}' 2>/dev/null\n",
                secret.display()
            )
        })
        .collect::<String>();
    let reads = run_confined(
        &kernel,
        &format!(
            "{reads}{}",
            [
                home.join("state"),
                root.join("alice/vault"),
                root.join("ops"),
                root.join("kstate")
            ]
            .iter()
            .map(|folder| format!(
                "echo agent > '{0}/new' || echo 'covered-write-refused {0}'\n",
                folder.display()
            ))
            .collect::<String>()
        ),
    );
    assert!(
        !reads.contains("secret-open") && !reads.contains(SECRET),
        "a declared secret reached the agent:\n{reads}"
    );
    for folder in [
        home.join("state"),
        root.join("alice/vault"),
        root.join("ops"),
        root.join("kstate"),
    ] {
        assert!(
            reads.contains(&format!("covered-write-refused {}", folder.display())),
            "a write into a covered folder fails:\n{reads}"
        );
        assert!(!folder.join("new").exists());
    }
    assert!(!output.contains(SECRET), "{output}");
    for secret in &secrets {
        assert_eq!(std::fs::read_to_string(secret).unwrap(), SECRET);
    }
}

/// The repo drills keep the durable state directly in the kernel home, which
/// makes the whole home a secret folder; the scratch folder the kernel gives
/// the agent there is still the agent's own. Claude creates its temp files
/// under TMPDIR first thing, so a hidden scratch folder ends every turn.
#[test]
fn a_provider_run_writes_its_scratch_when_the_kernel_home_holds_the_state() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    crate::test_support::isolated_env_test!();
    let kernel = DummyKernelHome::new();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(kernel.home.join("state.db").display().to_string());
    config.user_config.credential_vault.path = kernel.home.join("vault.json").display().to_string();
    super::configure(&config).expect("a state folder of the kernel home is accepted");
    let executable = kernel.workspace.parent().unwrap().join("bin/opencode");
    write(
        &executable,
        "#!/bin/sh\nmkdir -p \"$TMPDIR/provider\" && echo provider > \"$TMPDIR/provider/file\" && echo \"scratch-writable $TMPDIR\"\n",
    );
    std::fs::set_permissions(
        &executable,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    std::env::set_var("CHARIOX_OPENCODE_BIN", &executable);
    let request = crate::provider::LaunchProviderRequest::new(
        "room1",
        "opencode",
        "opencode",
        "default",
        "anthropic/claude-sonnet-4",
    )
    .with_agent_id("agent-scratch1")
    .with_working_directory(kernel.workspace.clone());
    let run = crate::provider::ProviderProcessService::new()
        .start_run_provider_only(request)
        .expect("the provider run is planned")
        .run()
        .clone();
    let scratch = run
        .pty_env()
        .get("TMPDIR")
        .expect("the run has its scratch folder")
        .clone();
    assert_eq!(
        Path::new(&scratch),
        crate::agent_temp::dir("room1", "agent-scratch1").unwrap()
    );
    let output = std::process::Command::new(run.pty_program().expect("the run starts a process"))
        .args(run.pty_args())
        .envs(run.pty_env())
        .output()
        .expect("the provider process runs");
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.contains(&format!("scratch-writable {scratch}")),
        "{output}"
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&scratch).join("provider/file")).unwrap_or_default(),
        "provider\n",
        "the provider's scratch write is on disk:\n{output}"
    );
}

/// Whether `pid` still runs: a zombie waiting for its reaper has ended.
fn running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

#[test]
fn killing_the_sandbox_ends_the_program_it_confines() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    use std::io::BufRead as _;
    let kernel = DummyKernelHome::new();
    let launch = crate::provider::managed_isolated_utility_launch(
        "/bin/sh",
        vec!["-c".to_string(), "echo $$; exec sleep 300".to_string()],
        kernel.agent_environment(),
        Some(kernel.workspace.clone()),
        "agent-watched-process",
    )
    .expect("an agent command launch is planned");
    let mut leader = crate::provider::command_from_provider_launch(launch)
        .expect("an agent command is built")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("an agent command runs");
    let mut line = String::new();
    std::io::BufReader::new(leader.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let program: u32 = line.trim().parse().expect("the program reports its PID");
    assert_ne!(
        program,
        leader.id(),
        "the sandbox leads the confined program"
    );
    assert!(running(program));

    leader.kill().unwrap();
    leader.wait().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while running(program) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let survived = running(program);
    if survived {
        // SAFETY: the PID is the confined program this test started.
        unsafe { libc::kill(program as i32, libc::SIGKILL) };
    }
    assert!(!survived, "the confined program outlived its sandbox");
}

/// A user manager socket and a session bus as a login session has them: the
/// folder `XDG_RUNTIME_DIR` names, with listening sockets in it.
struct FakeUserSession {
    runtime: PathBuf,
    _listeners: Vec<std::os::unix::net::UnixListener>,
}

impl FakeUserSession {
    fn new(_kernel: &DummyKernelHome) -> Self {
        // A socket path must fit in SUN_LEN, which the test's temp folder may not.
        let runtime = PathBuf::from("/tmp").join(format!("sm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&runtime);
        std::fs::create_dir_all(runtime.join("systemd")).unwrap();
        let listeners = [runtime.join("systemd/private"), runtime.join("bus")]
            .iter()
            .map(|path| std::os::unix::net::UnixListener::bind(path).unwrap())
            .collect();
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", runtime.join("bus").display()),
        );
        Self {
            runtime,
            _listeners: listeners,
        }
    }
}

impl Drop for FakeUserSession {
    fn drop(&mut self) {
        std::env::remove_var("XDG_RUNTIME_DIR");
        std::env::remove_var("DBUS_SESSION_BUS_ADDRESS");
        let _ = std::fs::remove_dir_all(&self.runtime);
    }
}

/// Cell (a): the user's service manager and session bus start processes outside
/// the sandbox, where the state folder is not masked. Neither socket may be
/// reachable from an agent's shell.
#[test]
fn an_agent_shell_cannot_reach_the_user_manager_or_the_session_bus() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let session = FakeUserSession::new(&kernel);
    let runtime = session.runtime.display();
    let output = run_confined(
        &kernel,
        &format!(
            "if test -S '{runtime}/systemd/private'; then echo user-manager-open; else echo user-manager-closed; fi\n\
             if test -S '{runtime}/bus'; then echo session-bus-open; else echo session-bus-closed; fi\n\
             case \"$DBUS_SESSION_BUS_ADDRESS\" in '') echo bus-address-unset;; *) echo bus-address-set;; esac\n"
        ),
    );
    assert!(output.contains("user-manager-closed"), "{output}");
    assert!(output.contains("session-bus-closed"), "{output}");
    assert!(output.contains("bus-address-unset"), "{output}");
}

/// The shared test process must stay dumpable. A test that needs the non-dumpable flag
/// (PR_SET_DUMPABLE 0) runs it in an isolated child; this fails loudly if one ever leaks it
/// into the process every other test shares (PR_GET_DUMPABLE: 1 = dumpable).
fn assert_test_process_dumpable() {
    // SAFETY: PR_GET_DUMPABLE takes no pointers.
    let dumpable = unsafe { libc::prctl(libc::PR_GET_DUMPABLE) };
    assert_eq!(
        dumpable, 1,
        "a test made the shared test process non-dumpable: run PR_SET_DUMPABLE 0 in an isolated child"
    );
}

/// Cell (a), route 3: the kernel's own process shows its mounts, unmasked, under
/// /proc. A kernel that holds a local token is non-dumpable (PR_SET_DUMPABLE 0,
/// disable_kernel_process_dumpability), which makes its /proc files root-owned,
/// so a same-uid agent is refused and needs no pid namespace. Root bypasses the
/// flag, so the body runs in a child that is never root.
///
/// The flag belongs to the whole process, and tests run as threads of one process:
/// setting it here would make every later test lose /proc access to itself and its
/// children (process_environment PermissionDenied, kernel_access_grants timeouts) on
/// a non-root runner. So the test re-executes the test binary for this one test, as
/// an ordinary user, and the parent only checks that the child's assertions passed.
#[test]
fn an_agent_shell_cannot_read_the_kernels_state_through_its_process() {
    if !crate::test_support::has_unshared_user_namespace() {
        return;
    }
    use std::os::unix::process::CommandExt;
    const CHILD: &str = "CHARIOX_ROUTE3_NON_DUMPABLE_GUARD_CHILD";
    const NAME: &str = "an_agent_shell_cannot_read_the_kernels_state_through_its_process";
    if std::env::var_os(CHILD).is_some() {
        route3_guard_body();
        return;
    }
    assert_test_process_dumpable();
    if unsafe { libc::geteuid() } == 0 && !crate::test_support::test_binary_allows_other_execute() {
        return;
    }
    // The child is an ordinary user. Under scripts/check-test-temp.sh the parent's TMPDIR is a
    // root-owned 0700 directory the child cannot enter, so a root parent gives the child its own
    // temporary root (world-traversable, removed when this guard drops). A non-root parent's
    // TMPDIR already belongs to the same user as its child.
    struct ChildTemp(Option<std::path::PathBuf>);
    impl Drop for ChildTemp {
        fn drop(&mut self) {
            if let Some(path) = self.0.take() {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
    let child_temp = ChildTemp(if unsafe { libc::geteuid() } == 0 {
        use std::os::unix::fs::PermissionsExt as _;
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::path::PathBuf::from(format!(
            "/tmp/chariox-route3-guard-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("the child's temporary root");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777))
            .expect("the child's temporary root must be writable by an ordinary user");
        Some(dir)
    } else {
        None
    });
    let mut probe = std::process::Command::new("/proc/self/exe");
    probe
        .args([NAME, "--nocapture", "--test-threads=1"])
        .env(CHILD, "1");
    if let Some(dir) = &child_temp.0 {
        probe.env("TMPDIR", dir);
    }
    // SAFETY: only async-signal-safe libc calls between fork and exec.
    unsafe {
        probe.pre_exec(|| {
            // Root keeps CAP_DAC_OVERRIDE and would hide the very defect the guard stops.
            if libc::geteuid() == 0
                && (libc::setgroups(0, std::ptr::null()) != 0
                    || libc::setgid(65534) != 0
                    || libc::setuid(65534) != 0)
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = probe
        .output()
        .expect("the guard test re-executes the test binary");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success() && text.contains("1 passed"),
        "the isolated route 3 guard failed or did not run:\n{text}"
    );
    // A child that cannot unshare a user namespace skips and still reports `1 passed`.
    for line in crate::test_support::child_skip_lines(NAME, text.lines()) {
        eprintln!("{line}");
    }
    // The child's flag died with the child: this process is still dumpable.
    assert_test_process_dumpable();
}

/// The body of the route 3 guard, unchanged: it runs only in the isolated child.
fn route3_guard_body() {
    // SAFETY: geteuid and prctl take no pointers.
    assert_ne!(
        unsafe { libc::geteuid() },
        0,
        "root reads every /proc file; the child must run as an ordinary user"
    );
    let kernel = DummyKernelHome::new();
    assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) }, 0);
    let pid = std::process::id();
    let output = run_confined(
        &kernel,
        &format!(
            "if cat '/proc/{pid}/root{home}/vault/vault.json' >/dev/null 2>&1; then echo proc-root-open; else echo proc-root-closed; fi\n\
             if test -r '/proc/{pid}/environ'; then echo proc-environ-open; else echo proc-environ-closed; fi\n",
            home = kernel.home.display(),
        ),
    );
    assert!(output.contains("proc-root-closed"), "{output}");
    assert!(output.contains("proc-environ-closed"), "{output}");
    assert!(!output.contains(SECRET), "{output}");
}

/// The protected-path list is kept in one place: the mask covers exactly the
/// folders `protected_folders` names, and a folder added to the list is masked
/// without any change to the mask.
#[test]
fn the_mask_follows_the_one_list_of_protected_folders() {
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    assert_test_process_dumpable();
    let kernel = DummyKernelHome::new();
    let listed = super::protected_folders();
    assert!(listed.iter().any(|folder| folder.ends_with("state")));
    assert!(listed.iter().any(|folder| folder.ends_with("vault")));
    let masked = |secrets: super::Secrets| -> Vec<PathBuf> {
        let (_, args) = super::confine_command_around(
            secrets,
            "/bin/true".to_string(),
            Vec::new(),
            &kernel.agent_environment(),
            vec![kernel.workspace.clone()],
            &[],
        )
        .expect("a command is confined");
        args.windows(2)
            .filter(|pair| pair[0] == "--tmpfs")
            .map(|pair| PathBuf::from(&pair[1]))
            .collect()
    };
    let before = masked(super::Secrets {
        folders: listed.clone(),
    });
    for folder in &listed {
        assert!(
            before.contains(folder),
            "{folder:?} is listed but not masked"
        );
    }
    let added = kernel.home.join("added-secret-folder");
    std::fs::create_dir_all(&added).unwrap();
    let added = added.canonicalize().unwrap();
    assert!(!before.contains(&added));
    let mut longer = listed;
    longer.push(added.clone());
    assert!(masked(super::Secrets { folders: longer }).contains(&added));
}

#[cfg(target_os = "linux")]
#[test]
fn row2475_state_confinement_exposes_only_own_prompt_attachment_root_read_only() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    if !crate::test_support::has_user_namespaces() {
        return;
    }
    assert_test_process_dumpable();
    let kernel = DummyKernelHome::new();
    let own_root =
        crate::prompt_attachment_storage::ensure_inline_prompt_attachment_root("room-a", "agent-a")
            .expect("own attachment root");
    let sibling_root =
        crate::prompt_attachment_storage::ensure_inline_prompt_attachment_root("room-a", "agent-b")
            .expect("sibling attachment root");
    let other_room_root =
        crate::prompt_attachment_storage::ensure_inline_prompt_attachment_root("room-b", "agent-c")
            .expect("other-room attachment root");

    let own_file = own_root.join("notes.txt");
    let sibling_file = sibling_root.join("sibling.txt");
    let other_room_file = other_room_root.join("other.txt");
    std::fs::write(&own_file, "OWN_ATTACHMENT_VISIBLE_2475").unwrap();
    std::fs::write(&sibling_file, "SIBLING_SECRET_2475").unwrap();
    std::fs::write(&other_room_file, "OTHER_ROOM_SECRET_2475").unwrap();

    let base_dir = crate::prompt_attachment_storage::inline_prompt_attachment_base_dir();
    let script = format!(
        "echo own=$(cat '{}' 2>&1)\n\
         if cat '{}' >/dev/null 2>&1; then echo sibling=open; else echo sibling=masked; fi\n\
         if cat '{}' >/dev/null 2>&1; then echo other=open; else echo other=masked; fi\n\
         if ls '{}' 2>/dev/null | grep -q 'room-b'; then echo parent=open; else echo parent=closed; fi\n\
         if touch '{}' 2>/dev/null; then echo write=open; else echo write=ro; fi\n\
         if cat '{}/vault/vault.json' >/dev/null 2>&1; then echo vault=open; else echo vault=masked; fi\n\
         if cat '{}/state/kernel.db' >/dev/null 2>&1; then echo state=open; else echo state=masked; fi\n",
        own_file.display(),
        sibling_file.display(),
        other_room_file.display(),
        base_dir.display(),
        own_root.join("mutated.txt").display(),
        kernel.home.display(),
        kernel.home.display(),
    );
    let request = crate::provider::LaunchProviderRequest::new(
        "room-a", "claude", "claude", "default", "sonnet",
    )
    .with_agent_id("agent-a")
    .with_working_directory(kernel.workspace.clone());
    let launch = crate::provider::ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::Managed,
        process_label: "test-row2475-state-confinement".to_string(),
        pty_target: None,
        pty_program: Some("/bin/sh".to_string()),
        pty_args: vec!["-c".to_string(), script],
        pty_env: kernel.agent_environment(),
        pty_env_remove: Vec::new(),
        working_directory: Some(kernel.workspace.clone()),
        structured_endpoint: None,
    };
    let confined =
        crate::provider::managed_isolation::apply_managed_provider_isolation(launch, &request)
            .expect("default state confinement launch should succeed");

    let output = crate::provider::command_from_provider_launch(confined)
        .expect("confined command should build")
        .output()
        .expect("confined shell should run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "confined shell failed: status={:?} stdout={stdout} stderr={stderr}",
        output.status
    );
    assert!(
        stdout.contains("own=OWN_ATTACHMENT_VISIBLE_2475"),
        "agent must read its own prompt attachment inside default state confinement: {stdout}"
    );
    assert!(
        stdout.contains("sibling=masked"),
        "sibling agent's prompt attachment must stay masked: {stdout}"
    );
    assert!(
        stdout.contains("other=masked"),
        "other Room's prompt attachment must stay masked: {stdout}"
    );
    assert!(
        stdout.contains("parent=closed"),
        "parent prompt attachment directory must not expose neighbour rooms: {stdout}"
    );
    assert!(
        stdout.contains("write=ro"),
        "agent's own prompt attachment folder must be read-only: {stdout}"
    );
    assert!(
        stdout.contains("vault=masked"),
        "kernel vault must stay masked: {stdout}"
    );
    assert!(
        stdout.contains("state=masked"),
        "kernel state db must stay masked: {stdout}"
    );
    assert!(!stdout.contains("SIBLING_SECRET_2475"));
    assert!(!stdout.contains("OTHER_ROOM_SECRET_2475"));
    assert!(!stdout.contains(SECRET));

    // Running agent with NO prior attachments at launch: first file arrives after start AND after
    // a failed batch rollback; the running confined process must still see it via the same mount.
    let late_request = crate::provider::LaunchProviderRequest::new(
        "room-late",
        "claude",
        "claude",
        "default",
        "sonnet",
    )
    .with_agent_id("agent-late")
    .with_working_directory(kernel.workspace.clone());
    let late_root =
        crate::prompt_attachment_storage::inline_prompt_attachment_root("room-late", "agent-late");
    assert!(
        !late_root.exists(),
        "late attachment root should not exist before launch"
    );
    let late_script = "echo READY\nread target_path\ncat \"$target_path\"\n".to_string();
    let late_launch = crate::provider::ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::Managed,
        process_label: "test-row2475-late-attachment".to_string(),
        pty_target: None,
        pty_program: Some("/bin/sh".to_string()),
        pty_args: vec!["-c".to_string(), late_script],
        pty_env: kernel.agent_environment(),
        pty_env_remove: Vec::new(),
        working_directory: Some(kernel.workspace.clone()),
        structured_endpoint: None,
    };
    let late_confined = crate::provider::managed_isolation::apply_managed_provider_isolation(
        late_launch,
        &late_request,
    )
    .expect("late-attachment confinement should create root and succeed");
    assert!(
        late_root.is_dir(),
        "launch must create the agent's attachment root before bind-mounting"
    );
    let mut child = crate::provider::command_from_provider_launch(late_confined)
        .expect("late confined command should build")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("late confined child should start");
    let mut child_stdout = BufReader::new(child.stdout.take().expect("stdout"));
    let mut ready_line = String::new();
    child_stdout
        .read_line(&mut ready_line)
        .expect("read READY line");
    assert_eq!(ready_line.trim(), "READY");

    // Failed batch rollback while the provider is already running must not orphan the mount.
    let good = crate::session::PromptAttachment::new(
        "chariox-cloud://artifact/late-good",
        "text/plain",
        Some("late.txt".to_string()),
    )
    .with_contents_base64("TEFURV9BRlRFUl9TVEFSVF9BTkRfUk9MTEJBQ0tfMjQ3NQ==");
    let bad = crate::session::PromptAttachment::new(
        "chariox-cloud://artifact/late-bad",
        "text/plain",
        Some("broken.txt".to_string()),
    )
    .with_contents_base64("!!!bad-base64!!!");
    assert!(
        crate::prompt_attachment_storage::materialize_inline_prompt_attachments_tracked(
            "room-late",
            "agent-late",
            vec![good.clone(), bad],
        )
        .is_err()
    );
    let tracked = crate::prompt_attachment_storage::materialize_inline_prompt_attachments_tracked(
        "room-late",
        "agent-late",
        vec![good],
    )
    .expect("late valid attachment must materialize after rollback");
    let late_file = &tracked.created_files[0];

    {
        let mut child_stdin = child.stdin.take().expect("stdin");
        writeln!(child_stdin, "{}", late_file.display()).expect("send attachment path to child");
    }
    let mut body = String::new();
    child_stdout
        .read_line(&mut body)
        .expect("read attachment body from confined child");
    let status = child.wait().expect("wait late confined child");
    assert!(status.success(), "late confined child failed: {status:?}");
    assert_eq!(
        body.trim(),
        "LATE_AFTER_START_AND_ROLLBACK_2475",
        "already-running confined agent must read first attachment written after launch and rollback"
    );

    // Sign-in / provider-account runs must never receive a prompt attachment bind.
    let account_request = crate::provider::LaunchProviderRequest::new(
        "provider-account",
        "claude",
        "claude",
        "default",
        "sonnet",
    )
    .with_agent_id("agent-a")
    .with_working_directory(kernel.workspace.clone());
    let account_launch = crate::provider::ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::Managed,
        process_label: "test-row2475-account".to_string(),
        pty_target: None,
        pty_program: Some("/bin/true".to_string()),
        pty_args: Vec::new(),
        pty_env: kernel.agent_environment(),
        pty_env_remove: Vec::new(),
        working_directory: Some(kernel.workspace.clone()),
        structured_endpoint: None,
    };
    let account_confined = crate::provider::managed_isolation::apply_managed_provider_isolation(
        account_launch,
        &account_request,
    )
    .expect("provider-account confinement should succeed");
    assert!(
        !account_confined
            .pty_args
            .iter()
            .any(|arg| arg.contains("chariox-terminal-prompt-attachments")),
        "provider-account launch must never bind prompt attachments: {:?}",
        account_confined.pty_args
    );
}
