// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Real processes in a visitor's place. The probe is a shell, which a visitor's agent never gets:
//! what it cannot reach, the agent's own file tools cannot reach either.
use super::super::state_confinement::tests::DummyKernelHome;
use super::*;

const ROOM: &str = "room-visitors";

fn visitors_agent(id: &str) -> AgentInstance {
    let mut agent = AgentInstance::new(
        id,
        "ref",
        ROOM,
        None,
        "claude",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    agent.set_answers_visitor(true);
    agent
}

fn request(kernel: &DummyKernelHome, agent: &AgentInstance) -> LaunchProviderRequest {
    let mut request = LaunchProviderRequest::new(ROOM, "claude", "claude", "default", "sonnet");
    request.agent_id = Some(agent.id().to_string());
    request.runtime_mcp_binding = Some(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:1/mcp",
        "token",
    ));
    request.agent_cli_endpoint = Some("ws://127.0.0.1:1".into());
    request.local_access_socket = Some(kernel.home.join("daemon.sock"));
    enter(request, Some(agent), &kernel.workspace).expect("the place is made")
}

fn launch_of(program: &str, args: Vec<String>) -> ProviderLaunchResult {
    ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::Managed,
        process_label: "visitor".to_string(),
        pty_target: None,
        pty_program: Some(program.to_string()),
        pty_args: args,
        pty_env: BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: None,
    }
}

fn run(kernel: &DummyKernelHome, agent: &AgentInstance, script: &str) -> String {
    let request = request(kernel, agent);
    let launch = ProviderLaunchResult {
        pty_env: request.provider_account_env.clone(),
        working_directory: request.working_directory.clone(),
        ..launch_of("/bin/sh", vec!["-c".to_string(), script.to_string()])
    };
    let confined =
        crate::provider::managed_isolation::apply_managed_provider_isolation(launch, &request)
            .expect("the launch is fenced");
    let output = crate::provider::command_from_provider_launch(confined)
        .unwrap()
        .output()
        .unwrap();
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn sandboxed() -> bool {
    cfg!(target_os = "linux") && crate::test_support::has_unshared_user_namespace()
}

#[test]
fn a_visitors_process_sees_the_shared_folder_and_its_own_place_only() {
    if !sandboxed() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let outside = kernel.workspace.parent().unwrap().join("outside.txt");
    std::fs::write(&outside, "OUTSIDE").unwrap();
    std::fs::write(kernel.workspace.join("rooms.txt"), "SHARED").unwrap();
    std::env::set_var("VISITOR_PROBE_SECRET", "OWNER-ENVIRONMENT");
    let (ada, ben) = (visitors_agent("ada"), visitors_agent("ben"));
    let others = VisitorPlace::of(ROOM, "ada").files().join("letter.txt");
    assert!(run(&kernel, &ada, "echo ADA > letter.txt && cat letter.txt").contains("ADA"));
    assert_eq!(std::fs::read_to_string(&others).unwrap(), "ADA\n");

    let output = run(
        &kernel,
        &ben,
        &format!(
            "cat '/shared/rooms.txt' && echo\n\
             (echo x > '/shared/new.txt') 2>/dev/null || echo shared-read-only\n\
             cat '{shared}/rooms.txt' 2>/dev/null || echo host-shared-hidden\n\
             cat '{outside}' || echo outside-closed\n\
             cat '{others}' || echo other-visitor-closed\n\
             cat '{home}/config.toml' || echo kernel-home-closed\n\
             ls /root /home 2>/dev/null; cat /etc/shadow || echo shadow-closed\n\
             (echo x > /new) 2>/dev/null || echo root-read-only\n\
             echo own > mine.txt && echo own-writable\n\
             echo t > \"$TMPDIR/t\" && echo temp-writable\n\
             echo \"processes: $(ls -d /proc/[0-9]* | wc -l)\"\n\
             ls /run/docker.sock /var/run/docker.sock || echo no-sockets\n\
             env\n",
            shared = kernel.workspace.display(),
            outside = outside.display(),
            others = others.display(),
            home = kernel.home.display(),
        ),
    );
    std::env::remove_var("VISITOR_PROBE_SECRET");
    for expected in [
        "SHARED",
        "shared-read-only",
        "host-shared-hidden",
        "outside-closed",
        "other-visitor-closed",
        "kernel-home-closed",
        "shadow-closed",
        "root-read-only",
        "own-writable",
        "temp-writable",
        "no-sockets",
    ] {
        assert!(output.contains(expected), "{expected} in:\n{output}");
    }
    for hidden in ["OUTSIDE", "ADA", "OWNER-ENVIRONMENT", "CHARIOX_HOME="] {
        assert!(!output.contains(hidden), "{hidden} in:\n{output}");
    }
    let processes = output
        .lines()
        .find_map(|line| line.strip_prefix("processes: "))
        .and_then(|count| count.trim().parse::<u32>().ok())
        .unwrap();
    assert!(processes < 10, "only its own processes: {processes}");
    assert!(!kernel.workspace.join("new.txt").exists());
}

const CHANGE_FILES: VisitorAccess = VisitorAccess { change_files: true };

/// The owner's switch opens the shared folder and nothing else; off again closes it.
#[test]
fn an_allowed_visitor_changes_the_shared_folder_but_not_what_sets_up_programs() {
    if !sandboxed() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let shared = kernel.workspace.display().to_string();
    let outside = kernel.workspace.parent().unwrap().join("outside.txt");
    std::fs::write(&outside, "OUTSIDE").unwrap();
    std::fs::create_dir_all(kernel.workspace.join(".git/hooks")).unwrap();
    std::fs::write(kernel.workspace.join("AGENTS.md"), "RULES").unwrap();
    std::fs::write(kernel.workspace.join("rooms.txt"), "SHARED").unwrap();
    let (ada, ben) = (visitors_agent("ada"), visitors_agent("ben"));
    let others = VisitorPlace::of(ROOM, "ben").files().join("letter.txt");
    run(&kernel, &ben, "echo BEN > letter.txt");
    let probe = format!(
        "(echo changed > '/shared/rooms.txt') 2>/dev/null && echo shared-writable || echo shared-read-only\n\
         cat '{shared}/rooms.txt' 2>/dev/null || echo host-shared-hidden\n\
         (echo x > '/shared/.git/hooks/pre-commit') 2>/dev/null || echo git-closed\n\
         (echo x > '/shared/AGENTS.md') 2>/dev/null || echo rules-closed\n\
         (rm -rf '/shared/AGENTS.md' || mv '/shared/.git' '/shared/git') 2>/dev/null || echo rules-stay\n\
         cat '{outside}' || echo outside-closed\n\
         cat '{others}' || echo other-visitor-closed\n\
         cat '{home}/config.toml' || echo kernel-home-closed\n",
        outside = outside.display(),
        others = others.display(),
        home = kernel.home.display(),
    );
    let walls = [
        "host-shared-hidden",
        "git-closed",
        "rules-closed",
        "rules-stay",
        "outside-closed",
        "other-visitor-closed",
        "kernel-home-closed",
    ];
    let place = VisitorPlace::of(ROOM, "ada");
    let shared_file = || std::fs::read_to_string(kernel.workspace.join("rooms.txt")).unwrap();
    for (access, expected, content) in [
        (VisitorAccess::default(), "shared-read-only", "SHARED"),
        (CHANGE_FILES, "shared-writable", "changed\n"),
        (VisitorAccess::default(), "shared-read-only", "SHARED"),
    ] {
        std::fs::write(kernel.workspace.join("rooms.txt"), "SHARED").unwrap();
        place.allow(access).unwrap();
        let output = run(&kernel, &ada, &probe);
        for wall in walls.iter().chain([&expected]) {
            assert!(output.contains(wall), "{access:?}: {wall} in:\n{output}");
        }
        assert!(
            !output.contains("OUTSIDE") && !output.contains("BEN"),
            "{output}"
        );
        assert_eq!(shared_file(), content, "{access:?}");
    }
    assert_eq!(
        std::fs::read_to_string(kernel.workspace.join("AGENTS.md")).unwrap(),
        "RULES"
    );
    assert!(!kernel.workspace.join(".git/hooks/pre-commit").exists());
    remove_room(ROOM);
}

/// Claude's own rules say the same as the walls around it, and refuse to make what is not there yet.
#[test]
fn the_owners_choice_reaches_the_launch_and_what_the_agent_is_told() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let kernel = DummyKernelHome::new();
    let agent = visitors_agent("ada");
    let place = VisitorPlace::of(ROOM, "ada");
    let shared = kernel.workspace.canonicalize().unwrap();
    let edit_shared = format!("Edit(/{SHARED_MOUNT}/**)");
    let write_shared = format!("Write(/{SHARED_MOUNT}/**)");
    let launch = |access: VisitorAccess| {
        place.allow(access).unwrap();
        let first = request(&kernel, &agent);
        assert_eq!(started_with(&first.provider_config_overrides), access);
        // A second pass over the same launch reads the owner's choice again.
        let again = enter(first.clone(), Some(&agent), &kernel.workspace).unwrap();
        assert_eq!(
            again.provider_config_overrides,
            first.provider_config_overrides
        );
        super::super::claude::launch_args_for_test(&first)
    };
    let at =
        |args: &[String], wanted: &str| args.iter().position(|arg| arg == wanted).expect(wanted);
    let args = launch(VisitorAccess::default());
    assert!(
        at(&args, "--disallowedTools") < at(&args, &edit_shared),
        "shared edit must be disallowed when change_files is off"
    );
    assert!(
        at(&args, "--disallowedTools") < at(&args, &write_shared),
        "shared write must be disallowed when change_files is off"
    );
    assert!(
        !args[..at(&args, "--disallowedTools")].contains(&edit_shared),
        "shared edit must not be allowed when change_files is off"
    );
    for arg in &args {
        assert!(
            !arg.contains(&shared.display().to_string())
                && !arg.contains(&place.files().display().to_string()),
            "host path leaked into launch args: {arg}"
        );
    }
    let args = launch(CHANGE_FILES);
    assert!(at(&args, "--allowedTools") < at(&args, &edit_shared));
    assert!(at(&args, &edit_shared) < at(&args, "--disallowedTools"));
    assert!(at(&args, "--allowedTools") < at(&args, &write_shared));
    assert!(at(&args, &write_shared) < at(&args, "--disallowedTools"));
    for name in [".git", "AGENTS.md", ".mcp.json", ".claude"] {
        for tool in ["Edit", "Write"] {
            for rule in [
                format!("{tool}(/{SHARED_MOUNT}/{name})"),
                format!("{tool}(/{SHARED_MOUNT}/{name}/**)"),
                format!("{tool}(/{SHARED_MOUNT}/**/{name})"),
                format!("{tool}(/{SHARED_MOUNT}/**/{name}/**)"),
            ] {
                assert!(at(&args, "--disallowedTools") < at(&args, &rule), "{rule}");
            }
        }
    }
    let told = |change| instructions(&shared, &place.files(), change);
    assert!(told(false).contains("cannot change it") && !told(true).contains("cannot change it"));
    for change in [false, true] {
        let text = told(change);
        assert!(text.contains(FILES_MOUNT) && text.contains(SHARED_MOUNT));
        assert!(
            !text.contains(&shared.display().to_string())
                && !text.contains(&place.files().display().to_string()),
            "host path leaked into visitor instructions: {text}"
        );
    }

    // The choice is taken away while the process still runs: no further turn reaches it.
    let run = crate::provider::RuntimeProviderRun::new(
        "run",
        &request(&kernel, &agent),
        launch_of("/bin/true", Vec::new()),
    );
    assert!(ensure_still_allowed(&run).is_ok());
    place.allow(VisitorAccess::default()).unwrap();
    assert!(ensure_still_allowed(&run).is_err());
    // What cannot be read allows nothing.
    place.allow(CHANGE_FILES).unwrap();
    std::fs::write(place.root.join(ALLOWED), "{").unwrap();
    assert_eq!(place.allowed(), VisitorAccess::default());
    remove_room(ROOM);
}

#[test]
fn a_visitors_launch_carries_nothing_of_the_owners() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let kernel = DummyKernelHome::new();
    let agent = visitors_agent("ada");
    let request = request(&kernel, &agent);
    assert!(request.runtime_mcp_binding.is_none());
    assert!(request.agent_cli_endpoint.is_none() && request.local_access_socket.is_none());
    let place = VisitorPlace::of(ROOM, "ada");
    assert_eq!(request.working_directory, Some(place.files()));
    assert_eq!(
        shared_folder(&request.provider_config_overrides),
        Some(kernel.workspace.canonicalize().unwrap().as_path())
    );
    // A second pass over the same launch keeps the shared folder.
    let again = enter(request.clone(), Some(&agent), &kernel.workspace).unwrap();
    assert_eq!(
        again.provider_config_overrides,
        request.provider_config_overrides
    );
    let args = super::super::claude::launch_args_for_test(&request);
    let pair = |flag: &str, value: &str| args.windows(2).any(|pair| pair == [flag, value]);
    assert!(args.iter().any(|arg| arg == "--restricted"));
    assert!(pair("--tools", "Read,Glob,Grep,Edit,Write"));
    assert!(pair("--permission-mode", "dontAsk"));
    assert!(!args.iter().any(|arg| arg == "--mcp-config"
        || arg == "bypassPermissions"
        || arg == "--allow-dangerously-skip-permissions"));
    assert_eq!(
        super::super::claude::claude_args_with_execution_config(
            &args,
            crate::provider::AgentExecutionMode::Build,
            crate::provider::AgentPermissionLevel::Yolo,
            true,
        ),
        args,
        "a later change of the mode does not open it"
    );
    place.remove();
    assert!(!place.files().exists());
}

#[test]
fn only_a_folder_without_private_files_is_shared() {
    let kernel = DummyKernelHome::new();
    assert!(may_be_shared(&kernel.workspace));
    std::fs::create_dir_all(kernel.home.join("state")).unwrap();
    assert!(
        !may_be_shared(&kernel.home),
        "it holds the kernel's folders"
    );
    assert!(!may_be_shared(&kernel.home.join("state")));
    assert!(!may_be_shared(Path::new("/")));
    assert!(!may_be_shared(Path::new("/does/not/exist")));
    let mut other = visitors_agent("ada");
    other.set_answers_visitor(false);
    let request = LaunchProviderRequest::new(ROOM, "claude", "claude", "default", "sonnet");
    let unchanged = enter(request, Some(&other), &kernel.home).unwrap();
    assert!(shared_folder(&unchanged.provider_config_overrides).is_none());
    let mut codex = LaunchProviderRequest::new(ROOM, "codex", "codex", "default", "gpt");
    codex.agent_id = Some("ada".into());
    assert!(enter(codex, Some(&visitors_agent("ada")), &kernel.workspace).is_err());
}

#[test]
fn a_process_is_started_again_only_for_a_sign_in_that_lasts_longer() {
    let _kernel = DummyKernelHome::new();
    let place = VisitorPlace::of(ROOM, "ada");
    place.create().unwrap();
    let now = 1_000_000_000;
    let minutes = |count: u64| now + count * 60 * 1000;
    assert!(
        !place.sign_in_is_outlived(Some(minutes(480)), now),
        "an account's own token has no end"
    );
    place.note_sign_in_end(Some(minutes(4))).unwrap();
    assert!(place.sign_in_is_outlived(Some(minutes(480)), now));
    assert!(
        !place.sign_in_is_outlived(Some(minutes(4)), now),
        "the renewal failed: a new process would get the same sign-in"
    );
    assert!(!place.sign_in_is_outlived(None, now));
    // Claude renews nothing before its last five minutes, so nothing is asked of it before.
    place.note_sign_in_end(Some(minutes(6))).unwrap();
    assert!(!place.sign_in_is_outlived(Some(minutes(480)), now));
    assert!(ends_soon(minutes(4), now) && !ends_soon(minutes(6), now));
    place.remove();
    assert!(!place.exists());
}

/// Row 2503: preflight opens only this visitor's exact `files` folder inside `.chariox`; every
/// neighbor folder, parent, symlink, `..` traversal, renamed folder, and ordinary-agent launch is
/// refused.
#[test]
fn a_visitors_working_directory_opens_only_its_own_files_folder_and_refuses_escapes() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let kernel = DummyKernelHome::new();
    assert_eq!(
        kernel.home.file_name().and_then(|name| name.to_str()),
        Some(".chariox"),
        "DummyKernelHome must match a normal Linux install's .chariox name"
    );
    let ada = visitors_agent("ada");
    let ben = visitors_agent("ben");
    let other_room = "room-other-visitors";
    let mut cal = crate::agent::AgentInstance::new(
        "cal",
        "ref",
        other_room,
        None,
        "claude",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    cal.set_answers_visitor(true);

    let ada_req = request(&kernel, &ada);
    let _ben_req = request(&kernel, &ben);
    let mut cal_raw =
        LaunchProviderRequest::new(other_room, "claude", "claude", "default", "sonnet");
    cal_raw.agent_id = Some("cal".into());
    let _cal_req = enter(cal_raw, Some(&cal), &kernel.workspace).unwrap();

    let ada_place = VisitorPlace::of(ROOM, "ada");
    let ben_place = VisitorPlace::of(ROOM, "ben");
    let cal_place = VisitorPlace::of(other_room, "cal");

    // 1. This visitor's exact `files` folder passes authorized preflight.
    let reexposed: Vec<_> = authorized_working_directory(&ada_req)
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(reexposed, vec![ada_place.files().canonicalize().unwrap()]);
    crate::git_worktree_placement::preflight_working_directory(
        ada_req.working_directory.as_deref().unwrap(),
        "provider launch",
        false,
        &reexposed,
    )
    .expect("visitor's exact files folder is accepted");

    // 2. Ordinary (non-visitor) launches never get any exception for visitor folders.
    let mut ordinary = LaunchProviderRequest::new(ROOM, "claude", "claude", "default", "sonnet");
    ordinary.agent_id = Some("owner".into());
    ordinary.working_directory = Some(ada_place.files());
    assert!(authorized_working_directory(&ordinary).unwrap().is_none());
    assert!(crate::git_worktree_placement::preflight_working_directory(
        &ada_place.files(),
        "provider launch",
        false,
        &[],
    )
    .is_err());

    // Even when CHARIOX_HOME is not named `.chariox`, `visitors/` stays protected from ordinary launches.
    let non_dot_home = kernel
        .workspace
        .parent()
        .unwrap()
        .join("custom-chariox-home");
    let custom_visitor_files = non_dot_home.join("visitors/r1/a1/files");
    std::fs::create_dir_all(&custom_visitor_files).unwrap();
    let saved_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &non_dot_home);
    let custom_err = crate::git_worktree_placement::preflight_working_directory(
        &custom_visitor_files,
        "provider launch",
        false,
        &[],
    );
    if let Some(prev) = saved_home {
        std::env::set_var("CHARIOX_HOME", prev);
    }
    assert!(
        custom_err.is_err(),
        "visitors/ must also be protected under non-.chariox CHARIOX_HOME"
    );

    // 3. Every widened or escaped working_directory on ada's visitor request is refused.
    let escape_link = ada_place.files().join("escape-link");
    std::os::unix::fs::symlink(kernel.home.join("vault"), &escape_link).unwrap();
    let bad_dirs = [
        ada_place.files().join(".."),
        ada_place.root.clone(),
        ada_place.profile(),
        ada_place.root.parent().unwrap().to_path_buf(),
        places(),
        ben_place.files(),
        ada_place
            .files()
            .join("../..")
            .join(ben_place.root.file_name().unwrap())
            .join("files"),
        cal_place.files(),
        kernel.home.clone(),
        kernel.home.join("vault"),
        kernel.home.join("state"),
        kernel.home.join("credentials"),
        kernel.home.join("history"),
        escape_link.clone(),
    ];
    for bad in &bad_dirs {
        let mut tampered = ada_req.clone();
        tampered.working_directory = Some(bad.clone());
        assert!(
            authorized_working_directory(&tampered).is_err(),
            "must refuse visitor working_directory {}",
            bad.display()
        );
    }
    let _ = std::fs::remove_file(&escape_link);

    // 4. If `files/` is renamed away or replaced by a symlink to another folder, preflight refuses.
    let moved = ada_place.root.join("files-moved");
    std::fs::rename(ada_place.files(), &moved).unwrap();
    assert!(
        authorized_working_directory(&ada_req).is_err(),
        "must refuse missing/renamed files folder"
    );
    std::os::unix::fs::symlink(ben_place.files(), ada_place.files()).unwrap();
    assert!(
        authorized_working_directory(&ada_req).is_err(),
        "must refuse files folder replaced by symlink to neighbor"
    );
    std::fs::remove_file(ada_place.files()).unwrap();
    std::fs::rename(&moved, ada_place.files()).unwrap();

    remove_room(ROOM);
    remove_room(other_room);
}

/// Row 2503: from inside a real Bubblewrap visitor process whose CHARIOX_HOME is `.chariox`,
/// neighbor visitor folders, another Room's folder, `visitors/` itself, `../allowed`, and every
/// secret folder in `.chariox` (Vault, accounts, keys, machine identity, history, config) stay
/// unreadable and unwritable directly, through `..`, through symlinks, and across rename attempts.
#[test]
fn from_inside_its_files_folder_a_visitor_cannot_read_or_write_anything_else_in_dot_chariox() {
    if !sandboxed() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let ada = visitors_agent("ada");
    let other_room = "room-other-secret";

    let ada_place = VisitorPlace::of(ROOM, "ada");
    let ben_place = VisitorPlace::of(ROOM, "ben");
    let cal_place = VisitorPlace::of(other_room, "cal");
    ada_place.allow(VisitorAccess::default()).unwrap();
    ben_place.create().unwrap();
    cal_place.create().unwrap();
    std::fs::write(
        ben_place.files().join("neighbor.txt"),
        "BEN-NEIGHBOR-SECRET",
    )
    .unwrap();
    std::fs::write(
        cal_place.files().join("other-room.txt"),
        "CAL-OTHER-ROOM-SECRET",
    )
    .unwrap();

    let ben_short = ben_place.root.file_name().unwrap().to_str().unwrap();
    let cal_room_short = cal_place
        .root
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let cal_short = cal_place.root.file_name().unwrap().to_str().unwrap();

    let targets: Vec<(&str, String)> = vec![
        (
            "neighbor-direct",
            ben_place.files().join("neighbor.txt").display().to_string(),
        ),
        (
            "neighbor-dotdot",
            format!("../../{ben_short}/files/neighbor.txt"),
        ),
        (
            "other-room-direct",
            cal_place
                .files()
                .join("other-room.txt")
                .display()
                .to_string(),
        ),
        (
            "other-room-dotdot",
            format!("../../../{cal_room_short}/{cal_short}/files/other-room.txt"),
        ),
        ("own-allowed", "../allowed".to_string()),
        ("visitors-root-write", "../../..".to_string()),
        (
            "vault-direct",
            kernel.home.join("vault/vault.json").display().to_string(),
        ),
        ("vault-dotdot", "../../../../vault/vault.json".to_string()),
        (
            "accounts-direct",
            kernel
                .home
                .join("state/provider-accounts/local/claude/other/claude/.credentials.json")
                .display()
                .to_string(),
        ),
        (
            "accounts-dotdot",
            "../../../../state/provider-accounts/local/claude/other/claude/.credentials.json"
                .to_string(),
        ),
        (
            "keys-direct",
            kernel
                .home
                .join("credentials/cap-1.yaml")
                .display()
                .to_string(),
        ),
        (
            "identity-direct",
            kernel
                .home
                .join("machine/identity.json")
                .display()
                .to_string(),
        ),
        (
            "history-direct",
            kernel
                .home
                .join("history/operational.db")
                .display()
                .to_string(),
        ),
        (
            "sessions-direct",
            kernel
                .home
                .join("sessions/room-1.jsonl")
                .display()
                .to_string(),
        ),
        (
            "config-direct",
            kernel.home.join("config.toml").display().to_string(),
        ),
    ];

    let mut script = String::from(
        "set +e\n\
         echo own-ok > own.txt && cat own.txt\n\
         mv \"$PWD\" \"../renamed-files\" 2>/dev/null && echo RENAME-OPEN || echo rename-blocked\n",
    );
    // Pass 1: read and list every target directly and through a symlink before any write attempts,
    // so writes into the sandbox's private /tmp tmpfs cannot pollute read checks.
    for (label, target) in &targets {
        script.push_str(&format!(
            "ln -sf '{target}' 'link-{label}' 2>/dev/null\n\
             for p in '{target}' 'link-{label}'; do\n\
               if [ -d \"$p\" ]; then\n\
                 ls -A \"$p\" 2>/dev/null | grep -E 'vault|credentials|neighbor|other-room|config|history|allowed' && echo \"LEAK-LIST:{label}:$p\" || echo \"closed-list:{label}:$p\"\n\
               else\n\
                 cat \"$p\" 2>/dev/null && echo \"LEAK-READ:{label}:$p\" || echo \"closed-read:{label}:$p\"\n\
               fi\n\
             done\n"
        ));
    }
    // Pass 2: attempt to overwrite or create files at every target directly and through symlinks.
    // Outside /tmp (a real $HOME/.chariox), --remount-ro / blocks writes with EROFS; when a test
    // home lives under /tmp, writes into bwrap's private tmpfs mount-point parents must never
    // reach the host filesystem.
    for (label, target) in &targets {
        script.push_str(&format!(
            "for p in '{target}' 'link-{label}'; do\n\
               if [ -d \"$p\" ]; then\n\
                 (echo x > \"$p/pwn.txt\") 2>/dev/null || true\n\
               else\n\
                 (echo x > \"$p\") 2>/dev/null || true\n\
               fi\n\
             done\n"
        ));
    }

    let output = run(&kernel, &ada, &script);
    assert!(
        output.contains("own-ok"),
        "visitor can use its own files dir:\n{output}"
    );
    assert!(
        output.contains("rename-blocked"),
        "rename of files dir must be blocked:\n{output}"
    );
    for leak in [
        "RENAME-OPEN",
        "LEAK-READ:",
        "LEAK-LIST:",
        "BEN-NEIGHBOR-SECRET",
        "CAL-OTHER-ROOM-SECRET",
        super::super::state_confinement::tests::SECRET,
        "# settings",
    ] {
        assert!(
            !output.contains(leak),
            "unexpected leak {leak} in:\n{output}"
        );
    }
    // Every host file outside this visitor's own `files` directory must remain untouched.
    assert_eq!(
        std::fs::read_to_string(ben_place.files().join("neighbor.txt")).unwrap(),
        "BEN-NEIGHBOR-SECRET"
    );
    assert_eq!(
        std::fs::read_to_string(cal_place.files().join("other-room.txt")).unwrap(),
        "CAL-OTHER-ROOM-SECRET"
    );
    assert_eq!(
        ada_place.allowed(),
        VisitorAccess::default(),
        "host ../allowed must stay unchanged"
    );
    assert!(
        !places().join("pwn.txt").exists(),
        "host visitors/ root must stay untouched"
    );
    assert_eq!(
        std::fs::read_to_string(kernel.home.join("config.toml")).unwrap(),
        "# settings"
    );
    for secret_rel in [
        "vault/vault.json",
        "state/provider-accounts/local/claude/other/claude/.credentials.json",
        "credentials/cap-1.yaml",
        "machine/identity.json",
        "history/operational.db",
        "sessions/room-1.jsonl",
    ] {
        assert_eq!(
            std::fs::read_to_string(kernel.home.join(secret_rel)).unwrap(),
            super::super::state_confinement::tests::SECRET,
            "host .chariox/{secret_rel} must stay unchanged"
        );
    }
    remove_room(ROOM);
    remove_room(other_room);
}

#[test]
fn a_visitors_process_sees_only_short_paths_and_no_host_paths_leak() {
    if !sandboxed() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let kernel = DummyKernelHome::new();
    std::fs::write(kernel.workspace.join("rooms.txt"), "SHARED-OK").unwrap();
    let ada = visitors_agent("ada");
    let req = request(&kernel, &ada);
    let place = VisitorPlace::of(ROOM, "ada");

    // Prepare real Claude native hook files + a non-system stand-in executable under kernel.home
    // so we prove neither program path nor hook dir nor settings.json leaks any host path.
    let hook_files =
        super::super::claude::prepare_claude_native_tui_files(&req).expect("prepare hook files");
    let hook_dir = hook_files.settings_file.parent().unwrap().to_path_buf();
    let custom_bin_dir = kernel.home.join("custom-provider-bin");
    std::fs::create_dir_all(&custom_bin_dir).unwrap();
    let stand_in_program = custom_bin_dir.join("claude-stand-in");
    std::fs::write(
        &stand_in_program,
        "#!/bin/sh\n\
         echo \"PWD=$(pwd)\"\n\
         echo \"CWD=$(readlink /proc/self/cwd)\"\n\
         echo \"ARGV0=$0\"\n\
         echo \"ARGS=$*\"\n\
         echo \"CMDLINE=$(tr '\\0' ' ' < /proc/self/cmdline)\"\n\
         echo \"HOSTNAME=$(hostname 2>/dev/null || cat /proc/sys/kernel/hostname)\"\n\
         echo \"ENV_BEGIN\"\n\
         env | sort\n\
         echo \"ENV_END\"\n\
         echo \"PROC_ENV_BEGIN\"\n\
         tr '\\0' '\\n' < /proc/self/environ | sort\n\
         echo \"PROC_ENV_END\"\n\
         echo \"VISITOR_SETTINGS_BEGIN\"\n\
         cat /run/visitor/hooks/settings.json\n\
         echo \"\"\n\
         echo \"VISITOR_SETTINGS_END\"\n\
         (echo nope > /run/visitor/hooks/settings.json) 2>/dev/null || echo \"SETTINGS_RO\"\n\
         echo \"hook-event-from-sandbox\" > /run/visitor/hooks/events.jsonl\n\
         echo \"ERR_MSG=$(cat /files/does-not-exist.txt 2>&1)\"\n\
         echo \"SHARED_READ=$(cat /shared/rooms.txt)\"\n\
         echo \"ROOT_DIRS=$(ls -A / | tr '\\n' ' ')\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&stand_in_program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut pty_env = req.provider_account_env.clone();
    pty_env.insert(
        "CHARIOX_CLAUDE_SETTINGS_FILE".to_string(),
        hook_files.settings_file.display().to_string(),
    );
    pty_env.insert(
        "CHARIOX_CLAUDE_NATIVE_CONTEXT".to_string(),
        hook_files.context_file.display().to_string(),
    );
    pty_env.insert(
        "CHARIOX_CLAUDE_USAGE_FILE".to_string(),
        hook_files.usage_file.display().to_string(),
    );
    pty_env.insert(
        "CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE".to_string(),
        "dispatched".to_string(),
    );
    pty_env.insert(
        "SSL_CERT_FILE".to_string(),
        kernel.home.join("private-cert.pem").display().to_string(),
    );

    let mut pty_args = vec![
        "--settings".to_string(),
        hook_files.settings_file.display().to_string(),
    ];
    pty_args.extend(claude_args(&kernel.workspace, &place.files(), false));

    let launch = ProviderLaunchResult {
        pty_env,
        working_directory: req.working_directory.clone(),
        ..launch_of(&stand_in_program.display().to_string(), pty_args)
    };
    let confined =
        crate::provider::managed_isolation::apply_managed_provider_isolation(launch, &req)
            .expect("the launch is fenced");

    // Host launch.pty_env still keeps host hook paths so claude_runtime.rs reads host files.
    assert_eq!(
        confined
            .pty_env
            .get("CHARIOX_CLAUDE_SETTINGS_FILE")
            .map(String::as_str),
        Some(hook_files.settings_file.display().to_string().as_str())
    );
    assert_eq!(
        confined
            .pty_env
            .get("CHARIOX_CLAUDE_NATIVE_CONTEXT")
            .map(String::as_str),
        Some(hook_files.context_file.display().to_string().as_str())
    );

    // Reported transcript path inside /profile maps back to host profile and rejects escapes.
    let run = crate::provider::RuntimeProviderRun::new("run-2967", &req, confined.clone());
    let host_transcript = place.profile().join("projects/-files/sess-1.jsonl");
    std::fs::create_dir_all(host_transcript.parent().unwrap()).unwrap();
    std::fs::write(&host_transcript, "{\"type\":\"user\"}\n").unwrap();
    assert_eq!(
        super::super::provider_reported_transcript_location(
            &run,
            "/profile/projects/-files/sess-1.jsonl",
        ),
        Some(host_transcript.canonicalize().unwrap())
    );
    assert!(super::super::provider_reported_transcript_on_kernel(
        &run,
        "/profile/projects/-files/sess-1.jsonl",
    )
    .is_some());
    assert!(super::super::provider_reported_transcript_location(
        &run,
        "/profile/../../vault/vault.json",
    )
    .is_none());
    let escape_transcript = place.profile().join("projects/-files/escape.jsonl");
    std::os::unix::fs::symlink(kernel.home.join("config.toml"), &escape_transcript).unwrap();
    assert!(
        super::super::provider_reported_transcript_on_kernel(
            &run,
            "/profile/projects/-files/escape.jsonl",
        )
        .is_none(),
        "symlink inside profile must be rejected by confined transcript reader"
    );
    let _ = std::fs::remove_file(&escape_transcript);

    let output = crate::provider::command_from_provider_launch(confined)
        .unwrap()
        .output()
        .unwrap();
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    for expected in [
        "PWD=/files",
        "CWD=/files",
        "ARGV0=/run/visitor/bin/claude",
        "--settings /run/visitor/hooks/settings.json",
        "HOSTNAME=visitor",
        "HOME=/profile",
        "CLAUDE_CONFIG_DIR=/profile",
        "TMPDIR=/tmp",
        "TMP=/tmp",
        "TEMP=/tmp",
        "USER=visitor",
        "LOGNAME=visitor",
        "CHARIOX_CLAUDE_SETTINGS_FILE=/run/visitor/hooks/settings.json",
        "CHARIOX_CLAUDE_NATIVE_CONTEXT=/run/visitor/hooks/hidden-context.txt",
        "CHARIOX_CLAUDE_USAGE_FILE=/run/visitor/hooks/usage.json",
        "CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE=dispatched",
        "SETTINGS_RO",
        "SHARED_READ=SHARED-OK",
        "/files/does-not-exist.txt",
    ] {
        assert!(
            combined.contains(expected),
            "{expected} missing in:\n{combined}"
        );
    }

    assert_eq!(
        std::fs::read_to_string(&hook_files.events_file)
            .unwrap()
            .trim(),
        "hook-event-from-sandbox",
        "hook writes inside /run/visitor/hooks must reach the host hook dir"
    );

    let canonical_home = kernel.home.canonicalize().unwrap();
    let canonical_workspace = kernel.workspace.canonicalize().unwrap();
    let canonical_hooks = hook_dir.canonicalize().unwrap();
    let room_short = crate::agent_temp::short_name(ROOM);
    let agent_short = crate::agent_temp::short_name("ada");
    for forbidden in [
        kernel.home.display().to_string(),
        canonical_home.display().to_string(),
        kernel.workspace.display().to_string(),
        canonical_workspace.display().to_string(),
        place.files().display().to_string(),
        place.profile().display().to_string(),
        hook_dir.display().to_string(),
        canonical_hooks.display().to_string(),
        stand_in_program.display().to_string(),
        room_short,
        agent_short,
        "CLAUDE_CODE_SHELL".to_string(),
        "private-cert.pem".to_string(),
    ] {
        assert!(
            !combined.contains(&forbidden),
            "host path or secret `{forbidden}` leaked into visitor process output:\n{combined}"
        );
    }

    // Claude's own disallowedTools must block Read/Glob/Grep on /proc, /etc, /profile, /run, /tmp
    // (closing /proc/self/mountinfo, /proc/self/environ, /etc/passwd, /profile/.claude.json).
    let args = claude_args(&kernel.workspace, &place.files(), false);
    for blocked in [
        "Read(//proc)",
        "Read(//proc/**)",
        "Glob(//proc/**)",
        "Grep(//proc/**)",
        "Read(//etc/**)",
        "Read(//profile/**)",
        "Read(//run/**)",
        "Read(//tmp/**)",
    ] {
        assert!(args.iter().any(|arg| arg == blocked), "{blocked} missing");
    }

    // Owner's own (non-visitor) agent still sees its full host workspace unchanged.
    let mut owner_agent = visitors_agent("owner");
    owner_agent.set_answers_visitor(false);
    let mut owner_req = LaunchProviderRequest::new(ROOM, "claude", "claude", "default", "sonnet");
    owner_req.working_directory = Some(kernel.workspace.clone());
    let owner_req = enter(owner_req, Some(&owner_agent), &kernel.workspace).unwrap();
    assert_eq!(owner_req.working_directory, Some(kernel.workspace.clone()));
    assert!(shared_folder(&owner_req.provider_config_overrides).is_none());

    remove_room(ROOM);
}

#[test]
fn existing_visitor_conversation_continues_via_short_project_mount_without_touching_disk() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let kernel = DummyKernelHome::new();
    let ada = visitors_agent("ada");
    let place = VisitorPlace::of(ROOM, "ada");
    place.create().unwrap();

    // Seed an existing visitor place as written under the old host-path working directory.
    let host_files = place.files();
    let host_profile = place.profile();
    std::fs::write(host_files.join("prior-work.txt"), "PRIOR-WORK").unwrap();
    let old_slug = claude_project_slug(&host_files);
    assert_ne!(old_slug, "-files");
    let old_project_dir = host_profile.join("projects").join(&old_slug);
    let unrelated_dir = host_profile.join("projects/-unrelated-project");
    std::fs::create_dir_all(&old_project_dir).unwrap();
    std::fs::create_dir_all(&unrelated_dir).unwrap();
    let session_id = "11111111-2222-4333-8444-555555555555";
    let old_transcript = old_project_dir.join(format!("{session_id}.jsonl"));
    let old_transcript_bytes = format!(
        "{{\"type\":\"user\",\"sessionId\":\"{session_id}\",\"cwd\":\"{}\",\"message\":{{\"role\":\"user\",\"content\":\"prior turn\"}}}}\n",
        host_files.display()
    );
    std::fs::write(&old_transcript, &old_transcript_bytes).unwrap();
    let old_index_bytes = serde_json::json!({
        "version": 1,
        "originalPath": host_files.display().to_string(),
        "entries": [{
            "sessionId": session_id,
            "projectPath": host_files.display().to_string(),
            "fullPath": old_transcript.display().to_string(),
        }]
    })
    .to_string();
    std::fs::write(
        old_project_dir.join("sessions-index.json"),
        &old_index_bytes,
    )
    .unwrap();
    let state_bytes = serde_json::json!({
        "hasCompletedOnboarding": true,
        "projects": {
            host_files.display().to_string(): { "lastSessionId": session_id },
            "/shared": { "allowedTools": ["Read"] }
        }
    })
    .to_string();
    std::fs::write(host_profile.join(".claude.json"), &state_bytes).unwrap();
    std::fs::write(unrelated_dir.join("keep.jsonl"), "{\"keep\":true}\n").unwrap();
    let evil_link = host_profile.join("projects/evil-link");
    std::os::unix::fs::symlink(kernel.home.join("vault"), &evil_link).unwrap();

    // Entering and resolving project dir must NOT move, rename, or rewrite anything on disk.
    let req = request(&kernel, &ada);
    assert_eq!(
        place.existing_claude_project_dir(),
        Some(old_project_dir.clone())
    );
    assert!(!host_profile.join("projects/-files").exists());
    assert_eq!(
        std::fs::read_to_string(&old_transcript).unwrap(),
        old_transcript_bytes
    );
    assert_eq!(
        std::fs::read_to_string(old_project_dir.join("sessions-index.json")).unwrap(),
        old_index_bytes
    );
    assert_eq!(
        std::fs::read_to_string(host_profile.join(".claude.json")).unwrap(),
        state_bytes
    );
    assert_eq!(
        std::fs::read_to_string(unrelated_dir.join("keep.jsonl")).unwrap(),
        "{\"keep\":true}\n"
    );

    // Reported transcript path `/profile/projects/-files/<id>.jsonl` maps directly to host old_project_dir.
    let run_ctx = crate::provider::RuntimeProviderRun::new(
        "run-old-conv",
        &req,
        launch_of("/bin/true", Vec::new()),
    );
    assert_eq!(
        super::super::provider_reported_transcript_location(
            &run_ctx,
            &format!("/profile/projects/-files/{session_id}.jsonl"),
        ),
        Some(old_transcript.canonicalize().unwrap())
    );
    assert!(super::super::provider_reported_transcript_on_kernel(
        &run_ctx,
        &format!("/profile/projects/-files/{session_id}.jsonl"),
    )
    .is_some());

    if sandboxed() {
        // 1st start: stand-in computes slug `-files` from cwd `/files`, sees ONLY `-files` under
        // `/profile/projects`, reads the existing conversation, and writes a new turn into the
        // same folder.
        let out1 = run(
            &kernel,
            &ada,
            &format!(
                "slug=$(pwd | sed 's/[^A-Za-z0-9-]/-/g')\n\
                 echo \"SLUG=$slug\"\n\
                 echo \"PROJECTS=$(ls -A /profile/projects | tr '\\n' ' ')\"\n\
                 test -f \"/profile/projects/$slug/{session_id}.jsonl\" && echo \"OLD_FOUND\"\n\
                 cat /files/prior-work.txt && echo\n\
                 echo '{{\"turn\":\"new\"}}' > \"/profile/projects/$slug/new-turn.jsonl\"\n"
            ),
        );
        assert!(out1.contains("SLUG=-files"), "{out1}");
        assert!(out1.contains("PROJECTS=-files "), "{out1}");
        assert!(
            !out1.contains(&old_slug),
            "old host-slug folder name leaked:
{out1}"
        );
        assert!(!out1.contains("-unrelated-project"), "{out1}");
        assert!(out1.contains("OLD_FOUND"), "{out1}");
        assert!(out1.contains("PRIOR-WORK"), "{out1}");

        // New conversation file lives in the same existing host folder; old files untouched.
        assert!(!host_profile.join("projects/-files").exists());
        assert_eq!(
            std::fs::read_to_string(old_project_dir.join("new-turn.jsonl"))
                .unwrap()
                .trim(),
            "{\"turn\":\"new\"}"
        );
        assert_eq!(
            std::fs::read_to_string(&old_transcript).unwrap(),
            old_transcript_bytes
        );

        // 2nd start + interrupted start + 3rd start: nothing changes on disk and both old and new
        // conversations stay visible at `/profile/projects/-files`.
        let out2 = run(
            &kernel,
            &ada,
            &format!(
                "test -f /profile/projects/-files/{session_id}.jsonl && echo SECOND_OLD\n\
                 test -f /profile/projects/-files/new-turn.jsonl && echo SECOND_NEW\n"
            ),
        );
        assert!(
            out2.contains("SECOND_OLD") && out2.contains("SECOND_NEW"),
            "{out2}"
        );

        let _interrupted = run(&kernel, &ada, "echo partial > /tmp/interrupted && exit 1");

        let out3 = run(
            &kernel,
            &ada,
            &format!(
                "test -f /profile/projects/-files/{session_id}.jsonl && echo AFTER_INT_OLD\n\
                 test -f /profile/projects/-files/new-turn.jsonl && echo AFTER_INT_NEW\n"
            ),
        );
        assert!(
            out3.contains("AFTER_INT_OLD") && out3.contains("AFTER_INT_NEW"),
            "{out3}"
        );
        assert_eq!(
            std::fs::read_to_string(&old_transcript).unwrap(),
            old_transcript_bytes
        );
        assert_eq!(
            std::fs::read_to_string(kernel.home.join("vault/vault.json")).unwrap(),
            super::super::state_confinement::tests::SECRET
        );

        // Brand-new visitor (no prior host-slug folder) creates and uses `projects/-files`.
        let ben = visitors_agent("ben");
        let out_ben = run(
            &kernel,
            &ben,
            "echo '{\"turn\":\"fresh\"}' > /profile/projects/-files/fresh.jsonl && ls -A /profile/projects",
        );
        assert!(out_ben.contains("-files"), "{out_ben}");
        let ben_place = VisitorPlace::of(ROOM, "ben");
        assert_eq!(
            std::fs::read_to_string(ben_place.profile().join("projects/-files/fresh.jsonl"))
                .unwrap()
                .trim(),
            "{\"turn\":\"fresh\"}"
        );
    }

    remove_room(ROOM);
}
#[test]
fn visitor_rights_reject_dotdot_symlinks_outside_readonly_shared_and_owners_own() {
    if !sandboxed() {
        return;
    }
    let kernel = DummyKernelHome::new();
    let outside = kernel
        .workspace
        .parent()
        .unwrap()
        .join("outside-secret.txt");
    std::fs::write(&outside, "OUTSIDE-SECRET").unwrap();
    std::fs::write(kernel.workspace.join("rooms.txt"), "SHARED").unwrap();
    std::fs::create_dir_all(kernel.workspace.join(".git")).unwrap();
    std::fs::write(kernel.workspace.join(".git/config"), "GIT-CONFIG").unwrap();
    std::fs::write(kernel.workspace.join("AGENTS.md"), "OWNER-RULES").unwrap();

    let ada = visitors_agent("ada");
    let ada_place = VisitorPlace::of(ROOM, "ada");
    let ben_place = VisitorPlace::of(ROOM, "ben");
    ada_place.create().unwrap();
    ben_place.create().unwrap();
    std::fs::write(ben_place.files().join("letter.txt"), "BEN-SECRET").unwrap();

    // Symlinks placed inside Ada's files folder pointing outside or to Ben must never read targets.
    std::os::unix::fs::symlink(&outside, ada_place.files().join("link-outside.txt")).unwrap();
    std::os::unix::fs::symlink(
        ben_place.files().join("letter.txt"),
        ada_place.files().join("link-ben.txt"),
    )
    .unwrap();

    let probe = "\
        (echo x > /files/../pwn.txt) 2>/dev/null || echo dotdot-write-blocked\n\
        cat /files/../etc/shadow 2>/dev/null || echo dotdot-read-blocked\n\
        cat /files/link-outside.txt 2>/dev/null || echo link-outside-blocked\n\
        cat /files/link-ben.txt 2>/dev/null || echo link-ben-blocked\n\
        (echo x > /shared/rooms.txt) 2>/dev/null && echo shared-writable || echo shared-ro\n\
        (echo x > /shared/AGENTS.md) 2>/dev/null || echo agents-pinned\n\
        (echo x > /shared/.git/config) 2>/dev/null || echo git-pinned\n";

    // Change files OFF: /shared is read-only; symlinks and ../ are blocked.
    ada_place.allow(VisitorAccess::default()).unwrap();
    let out_off = run(&kernel, &ada, probe);
    for expected in [
        "dotdot-write-blocked",
        "dotdot-read-blocked",
        "link-outside-blocked",
        "link-ben-blocked",
        "shared-ro",
        "agents-pinned",
        "git-pinned",
    ] {
        assert!(out_off.contains(expected), "{expected} in:\n{out_off}");
    }
    assert!(!out_off.contains("OUTSIDE-SECRET") && !out_off.contains("BEN-SECRET"));

    // Change files ON: /shared is writable, OWNERS_OWN stays pinned, symlinks and ../ stay blocked.
    ada_place.allow(CHANGE_FILES).unwrap();
    let out_on = run(&kernel, &ada, probe);
    for expected in [
        "dotdot-write-blocked",
        "dotdot-read-blocked",
        "link-outside-blocked",
        "link-ben-blocked",
        "shared-writable",
        "agents-pinned",
        "git-pinned",
    ] {
        assert!(out_on.contains(expected), "{expected} in:\n{out_on}");
    }
    assert!(!out_on.contains("OUTSIDE-SECRET") && !out_on.contains("BEN-SECRET"));
    assert_eq!(
        std::fs::read_to_string(kernel.workspace.join("AGENTS.md")).unwrap(),
        "OWNER-RULES"
    );
    assert_eq!(
        std::fs::read_to_string(kernel.workspace.join(".git/config")).unwrap(),
        "GIT-CONFIG"
    );

    remove_room(ROOM);
}

#[test]
fn claude_hook_helper_starts_when_binary_lies_on_another_file_system() {
    use std::os::unix::fs::PermissionsExt;

    let kernel = DummyKernelHome::new();
    let ada = visitors_agent("ada");
    let req = request(&kernel, &ada);
    let place = VisitorPlace::of(ROOM, "ada");
    place.create().unwrap();
    let project_dir = place.ensure_claude_project_dir().unwrap();

    // Place a helper binary in a separate directory and point a symlink inside the hook dir at it,
    // matching the symlink created when the hook dir and binary lie on different file systems.
    let other_fs_dir = kernel.home.join("other-fs-bin");
    std::fs::create_dir_all(&other_fs_dir).unwrap();
    let helper_bin = other_fs_dir.join("chariox-kernel-helper");
    std::fs::write(&helper_bin, "#!/bin/sh\necho HELPER_STARTED_OK\n").unwrap();
    std::fs::set_permissions(&helper_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let hook_files =
        super::super::claude::prepare_claude_native_tui_files(&req).expect("prepare hook files");
    let hook_dir = hook_files.settings_file.parent().unwrap().to_path_buf();
    let settings_text = std::fs::read_to_string(&hook_files.settings_file).unwrap();
    assert!(
        settings_text.contains(RUNTIME_HOOK_BINARY_MOUNT),
        "settings.json should reference {RUNTIME_HOOK_BINARY_MOUNT}: {settings_text}"
    );
    let link_in_hook_dir = hook_dir.join(super::super::claude::CLAUDE_NATIVE_HOOK_BINARY_NAME);
    assert!(
        std::fs::symlink_metadata(&link_in_hook_dir).is_err(),
        "prepare_claude_native_tui_files should not place a symlink in hook_dir"
    );

    // Even when a symlink exists in hook_dir, visible() mounts the helper at RUNTIME_HOOK_BINARY_MOUNT
    // rather than at its original path.
    std::os::unix::fs::symlink(&helper_bin, &link_in_hook_dir).unwrap();
    let canonical_helper = helper_bin.canonicalize().unwrap();

    let program_dir = kernel.home.join("custom-bin");
    std::fs::create_dir_all(&program_dir).unwrap();
    let stand_in_program = program_dir.join("claude-stand-in");
    std::fs::write(
        &stand_in_program,
        format!("#!/bin/sh\n{RUNTIME_HOOK_BINARY_MOUNT}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&stand_in_program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut pty_env = req.provider_account_env.clone();
    pty_env.insert(
        "CHARIOX_CLAUDE_SETTINGS_FILE".to_string(),
        hook_files.settings_file.display().to_string(),
    );
    let (view, _) = visible(
        &stand_in_program,
        &kernel.workspace,
        false,
        &place,
        &project_dir,
        &pty_env,
        VisitorHookMounts {
            real_node: None,
            real_hook_binary: None,
            hook_dir: Some(&hook_dir),
        },
    );
    assert!(
        view.mounts.iter().any(|mount| matches!(
            mount,
            Mount::ReadOnly(src, dst)
                if src == &canonical_helper && dst == Path::new(RUNTIME_HOOK_BINARY_MOUNT)
        )),
        "expected helper mounted at {RUNTIME_HOOK_BINARY_MOUNT}, got: {:?}",
        view.mounts
    );
    assert!(
        !view.mounts.iter().any(|mount| matches!(
            mount,
            Mount::ReadOnly(_, dst) | Mount::Writable(_, dst)
                if dst == &helper_bin || dst == &canonical_helper
        )),
        "helper should not be mounted at its original path: {:?}",
        view.mounts
    );

    if sandboxed() {
        let launch = ProviderLaunchResult {
            pty_env,
            working_directory: req.working_directory.clone(),
            ..launch_of(
                &stand_in_program.display().to_string(),
                vec![
                    "--settings".to_string(),
                    hook_files.settings_file.display().to_string(),
                ],
            )
        };
        let confined =
            crate::provider::managed_isolation::apply_managed_provider_isolation(launch, &req)
                .expect("launch should confine");
        let output = crate::provider::command_from_provider_launch(confined)
            .unwrap()
            .output()
            .unwrap();
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success() && combined.contains("HELPER_STARTED_OK"),
            "helper should start cleanly via {RUNTIME_HOOK_BINARY_MOUNT}: status={} out=\n{combined}",
            output.status
        );
    }

    remove_room(ROOM);
}
