// MP-08 / MP-11, A01 focused policy regressions; same tests run against base.

fn agent(id: &str, parent: Option<&str>) -> crate::agent::AgentInstance {
    let mut a = crate::agent::AgentInstance::new(
        id,
        format!("ref-{id}"),
        "room",
        Some(id.into()),
        "dev-stub",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    a.set_parent_agent(parent.map(crate::agent::AgentRef::local));
    a
}

fn session() -> crate::session::RuntimeSession {
    crate::session::RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "kernel",
    )
}

#[test]
fn room_admission_child_is_controlled_by_its_parent() {
    let a = agent("a", None);
    let b = agent("b", Some("a"));
    let result = super::request::meta_agent_request(
        &session(),
        &a,
        &["alias".into(), "b".into(), "new-name".into()],
        &[a.clone(), b],
        true,
    );
    assert!(result.is_ok(), "A01-S02: the parent controls its child");
}

#[test]
fn room_admission_any_agent_above_names_a_grandchild_for_delete() {
    let a = agent("a", None);
    let b = agent("b", Some("a"));
    let d = agent("d", Some("b"));
    let agents = [a.clone(), b.clone(), d];
    let delete = |actor: &crate::agent::AgentInstance| {
        super::request::meta_agent_request(
            &session(),
            actor,
            &["delete".into(), "d".into()],
            &agents,
            true,
        )
    };
    // Row 405: the command parses for any agent; room admission judges who may delete.
    assert!(delete(&a).is_ok(), "an agent above it names a grandchild");
    assert!(delete(&b).is_ok(), "the direct parent deletes its child");
}

#[test]
fn room_admission_sibling_peer_and_ancestor_parse_and_admission_decides() {
    let a = agent("a", None);
    let b = agent("b", Some("a"));
    let sibling = agent("s", Some("a"));
    let peer = agent("p", None);
    let agents = [a.clone(), b.clone(), sibling.clone(), peer.clone()];
    // Row 405: the command parses for these too; room admission refuses deleting the caller
    // itself or an agent above it (authorize_delete_scope), outside the Room and for guests.
    for (actor, target) in [(&b, "s"), (&a, "p"), (&b, "a"), (&b, "b")] {
        let result = super::request::meta_agent_request(
            &session(),
            actor,
            &["delete".into(), target.into()],
            &agents,
            true,
        );
        assert!(result.is_ok(), "{} names {target}: {result:?}", actor.id());
    }
}

#[test]
fn room_admission_a_parent_cycle_ends_the_walk() {
    let a = agent("a", Some("b"));
    let b = agent("b", Some("a"));
    let outsider = agent("o", None);
    assert!(
        crate::runtime::room_tool_admission::in_subtree(&outsider, &a, &[a.clone(), b]).is_err(),
        "a corrupt cycle must end, not loop"
    );
}

#[test]
fn room_admission_peer_workflow_node_binding_needs_no_controller() {
    let a = agent("a", None);
    let p = agent("peer", None);
    let result = super::request::meta_workflow_request(
        &session(),
        &a,
        &["node".into(), "add".into(), "flow".into(), "peer".into()],
        &[p],
        true,
    );
    assert!(
        result.is_ok(),
        "A01 regular room peer may be bound to a workflow"
    );
}

#[test]
fn room_admission_admits_the_environment_commands_and_no_other() {
    let admitted = |line: &str| {
        let tokens = crate::runtime::metaagent_command_registry::tokenize_command(line).unwrap();
        crate::runtime::room_tool_admission::command(&tokens).is_ok()
    };
    for line in [
        "environment status",
        "environment update",
        "environment update from builder",
        "environment setup",
        "environment check",
    ] {
        assert!(admitted(line), "{line}");
    }
    assert!(!admitted("environment drop"));
    assert!(!admitted("credential list"));
}

#[test]
fn spawn_flags_carry_the_free_choices_and_the_bounded_ones() {
    let args = |line: &str| -> Vec<String> { line.split_whitespace().map(str::to_owned).collect() };
    let spawn = super::spawn_args::parse_meta_agent_spawn_args(
        &args("w1 --account-profile team-b --permission required --deadline 90m --command-id c-1"),
        &session(),
    )
    .unwrap();
    // The account profile is a choice, not an authority limit.
    assert_eq!(spawn.account_profile.as_deref(), Some("team-b"));
    assert_eq!(
        spawn.permission_level,
        Some(crate::provider::AgentPermissionLevel::Required)
    );
    assert_eq!(
        spawn.deadline,
        Some(std::time::Duration::from_secs(90 * 60))
    );
    assert_eq!(spawn.command_id.as_deref(), Some("c-1"));
    for bad in [
        "w1 --permission root",
        "w1 --deadline soon",
        "w1 --deadline 0m",
        "w1 --command-id",
    ] {
        assert!(
            super::spawn_args::parse_meta_agent_spawn_args(&args(bad), &session()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn deadline_values_are_checked_by_both_commands_without_panicking() {
    let parent = agent("p", None);
    let child = agent("c", Some("p"));
    let agents = [parent.clone(), child];
    let set = |value: &str| {
        super::request::meta_agent_request(
            &session(),
            &parent,
            &["deadline".into(), "c".into(), value.into()],
            &agents,
            true,
        )
    };
    let spawn = |value: &str| {
        super::spawn_args::parse_meta_agent_spawn_args(
            &["w1".into(), "--deadline".into(), value.into()],
            &session(),
        )
        .map(|spawn| spawn.deadline)
    };
    for bad in ["30秒", "30ｍ", "", "0s", "m", "99999999999999999999d", "1é"] {
        let duration_error = |result: Result<(), crate::error::DaemonError>| {
            matches!(
                result,
                Err(crate::error::DaemonError::LocalTransport { ref message, .. })
                    if message.starts_with("a deadline is a duration")
            )
        };
        assert!(duration_error(set(bad).map(|_| ())), "set {bad:?}");
        assert!(duration_error(spawn(bad).map(|_| ())), "spawn {bad:?}");
    }
    for (good, seconds) in [("90s", 90), ("30m", 1_800), ("2h", 7_200), ("1d", 86_400)] {
        assert!(set(good).is_ok(), "set {good}");
        assert_eq!(
            spawn(good).unwrap(),
            Some(std::time::Duration::from_secs(seconds)),
            "spawn {good}"
        );
    }
}

fn settings(
    actor: &crate::agent::AgentInstance,
    agents: &[crate::agent::AgentInstance],
    args: &[&str],
) -> Result<crate::local::LocalDaemonRequest, crate::error::DaemonError> {
    let mut tokens = vec!["settings".to_string(), "set".to_string()];
    tokens.extend(args.iter().map(|arg| arg.to_string()));
    super::request::meta_agent_request(&session(), actor, &tokens, agents, true)
}

#[test]
fn settings_set_changes_the_callers_own_profile_by_default() {
    let a = agent("a", None);
    let request = settings(
        &a,
        std::slice::from_ref(&a),
        &[
            "--model",
            "sonnet",
            "--effort",
            "high",
            "--reason",
            "deeper review",
        ],
    )
    .expect("an agent changes itself");
    let crate::local::LocalDaemonRequest::UpdateAgentProfile(request) = request else {
        panic!("a model and effort are a profile change");
    };
    assert_eq!(request.agent_id, "a");
    assert_eq!(request.model.as_deref(), Some("sonnet"));
    assert_eq!(request.effort.as_deref(), Some("high"));
    assert_eq!(request.reason.as_deref(), Some("deeper review"));
}

#[test]
fn settings_set_changes_mode_permission_and_directory_as_a_config() {
    let a = agent("a", None);
    let request = settings(
        &a,
        std::slice::from_ref(&a),
        &[
            "--mode",
            "plan",
            "--permission",
            "required",
            "--dir",
            "/work/tree",
        ],
    )
    .unwrap();
    let crate::local::LocalDaemonRequest::UpdateAgentConfig(request) = request else {
        panic!("mode, permission and directory are a config change");
    };
    assert_eq!(
        request.execution_mode,
        Some(crate::provider::AgentExecutionMode::Plan)
    );
    assert_eq!(
        request.permission_level,
        Some(crate::provider::AgentPermissionLevel::Required)
    );
    assert_eq!(request.worktree_id.as_deref(), Some("/work/tree"));
}

#[test]
fn settings_set_reaches_an_agent_below_and_no_other() {
    let a = agent("a", None);
    let child = agent("c", Some("a"));
    let sibling = agent("s", None);
    let agents = [a.clone(), child.clone(), sibling];
    assert!(settings(&a, &agents, &["c", "--model", "sonnet"]).is_ok());
    // Row 405 (PA11): another of the owner's agents parses too; room admission judges it.
    assert!(settings(&child, &agents, &["a", "--model", "sonnet"]).is_ok());
    assert!(settings(&child, &agents, &["s", "--model", "sonnet"]).is_ok());
}

#[test]
fn settings_set_refuses_a_mixed_command_and_an_empty_one() {
    let a = agent("a", None);
    assert!(settings(
        &a,
        std::slice::from_ref(&a),
        &["--model", "sonnet", "--mode", "plan"]
    )
    .is_err());
    assert!(settings(&a, std::slice::from_ref(&a), &[]).is_err());
    assert!(settings(&a, std::slice::from_ref(&a), &["--mode", "sideways"]).is_err());
}

#[test]
fn room_admission_admits_the_settings_command() {
    let tokens = |text: &str| text.split(' ').map(str::to_string).collect::<Vec<_>>();
    assert!(
        crate::runtime::room_tool_admission::command(&tokens("agent settings set --model x"))
            .is_ok()
    );
}

#[test]
fn row275_agent_move_parses_remote_and_local_requests_and_rejects_self_or_invalid_flags() {
    let parent = agent("parent", None);
    let child = agent("child", Some("parent"));
    let agents = [parent.clone(), child.clone()];
    let s = session();
    let parse = |args: &[&str]| {
        let owned: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        super::request::meta_agent_request(&s, &parent, &owned, &agents, true)
    };

    let remote = parse(&["move", "child", "--kernel", "boat-small-1"]).expect("move to kernel");
    assert!(matches!(
        remote,
        crate::local::LocalDaemonRequest::MoveAgentToRemote(req)
            if req.session_id == s.id() && req.agent_ref == "child" && req.machine_ref == "boat-small-1"
    ));

    let remote_machine =
        parse(&["move", "child", "--machine", "hetzner-1"]).expect("move to machine");
    assert!(matches!(
        remote_machine,
        crate::local::LocalDaemonRequest::MoveAgentToRemote(req)
            if req.agent_ref == "child" && req.machine_ref == "hetzner-1"
    ));

    let local = parse(&["move", "child", "--local"]).expect("return to local");
    assert!(matches!(
        local,
        crate::local::LocalDaemonRequest::MoveAgentToLocal(req)
            if req.session_id == s.id() && req.agent_ref == "child" && !req.abort_pending
    ));

    let abort =
        parse(&["move", "child", "--local", "--abort-pending"]).expect("abort pending move");
    assert!(matches!(
        abort,
        crate::local::LocalDaemonRequest::MoveAgentToLocal(req)
            if req.agent_ref == "child" && req.abort_pending
    ));

    assert!(parse(&["move", "parent", "--kernel", "boat-1"]).is_err(), "self-move refused");
    assert!(parse(&["move", "child"]).is_err(), "missing destination refused");
    assert!(
        parse(&["move", "child", "--kernel", "boat-1", "--local"]).is_err(),
        "conflicting destination flags refused"
    );
    assert!(
        parse(&["move", "child", "--kernel", "boat-1", "--abort-pending"]).is_err(),
        "abort-pending with --kernel refused"
    );
    assert!(
        parse(&["move", "child", "--kernel"]).is_err(),
        "missing kernel value refused"
    );
}
