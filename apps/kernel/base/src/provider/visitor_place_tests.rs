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
            "cat '{shared}/rooms.txt' && echo\n\
             (echo x > '{shared}/new.txt') 2>/dev/null || echo shared-read-only\n\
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
        "(echo changed > '{shared}/rooms.txt') 2>/dev/null && echo shared-writable || echo shared-read-only\n\
         (echo x > '{shared}/.git/hooks/pre-commit') 2>/dev/null || echo git-closed\n\
         (echo x > '{shared}/AGENTS.md') 2>/dev/null || echo rules-closed\n\
         (rm -rf '{shared}/AGENTS.md' || mv '{shared}/.git' '{shared}/git') 2>/dev/null || echo rules-stay\n\
         cat '{outside}' || echo outside-closed\n\
         cat '{others}' || echo other-visitor-closed\n\
         cat '{home}/config.toml' || echo kernel-home-closed\n",
        outside = outside.display(),
        others = others.display(),
        home = kernel.home.display(),
    );
    let walls = [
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
    let edit = format!("Edit(/{}/**)", shared.display());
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
    let args = launch(VisitorAccess::default());
    assert!(!args.contains(&edit) && !args.iter().any(|arg| arg == "--disallowedTools"));
    let args = launch(CHANGE_FILES);
    let at = |wanted: &str| args.iter().position(|arg| arg == wanted).expect(wanted);
    assert!(at("--allowedTools") < at(&edit) && at(&edit) < at("--disallowedTools"));
    for name in [".git", "AGENTS.md", ".mcp.json", ".claude"] {
        for rule in [
            format!("Edit(/{}/**/{name})", shared.display()),
            format!("Edit(/{}/**/{name}/**)", shared.display()),
        ] {
            assert!(at("--disallowedTools") < at(&rule), "{rule}");
        }
    }
    let told = |change| instructions(&shared, &place.files(), change);
    assert!(told(false).contains("cannot change it") && !told(true).contains("cannot change it"));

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
