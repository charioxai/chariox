use super::*;
use crate::{app::DaemonApp, config::DaemonConfig};

fn source(operation: &str, released: bool) -> MoveSource {
    MoveSource {
        identity: AgentMoveIdentity {
            operation_id: operation.into(),
            generation: 1,
            home_kernel_id: "home".into(),
            home_session_id: "room".into(),
            home_agent_id: "agent".into(),
            owner_user_id: "owner".into(),
            source_kernel_id: "source".into(),
            target_kernel_id: "target".into(),
            home_key_thumbprint: String::new(),
            source_key_thumbprint: String::new(),
            target_key_thumbprint: String::new(),
            target_public_key: String::new(),
        },
        session_id: "room".into(),
        agent_id: "agent".into(),
        provider_run_id: None,
        stopped: true,
        released,
        capture: None,
        retired: false,
    }
}

#[test]
fn row2907_damaged_move_opens_the_kernel_without_releasing_or_overwriting_the_move() {
    let config = DaemonConfig::for_tests();
    let root = config.private_runtime_state_root().join("agent-moves");
    let store = AgentMoveStore::open(root.clone());
    let path = store.record_path("move", "source");
    let damaged = b"{private-incomplete-record";
    fs::write(&path, damaged).unwrap();
    drop(store);

    let logs = crate::logging::capture::start();
    let app = DaemonApp::bootstrap(config.clone()).expect("a damaged move must not stop startup");
    let moves = &app.agent_moves;
    assert!(moves.dispatch_fenced("room", "agent"));
    let refusal = moves
        .with_admission("room", Some("agent"), None, || Ok(()))
        .unwrap_err();
    assert!(refusal.to_string().contains("move record"));
    assert!(moves.save_source(source("move", true)).is_err());
    assert_eq!(fs::read(&path).unwrap(), damaged);
    assert!(logs
        .records()
        .iter()
        .any(|line| line.contains("move record") && line.contains("restart")));
    assert!(!logs
        .records()
        .iter()
        .any(|line| line.contains("private-incomplete-record")));
    drop(app);
}

#[test]
fn row2907_all_roles_and_a_misnamed_record_stay_fenced_across_reopening() {
    for role in ["home", "source", "target"] {
        let config = DaemonConfig::for_tests();
        let root = config.private_runtime_state_root().join("agent-moves");
        let store = AgentMoveStore::open(root.clone());
        let path = store.record_path("move", role);
        let bytes = serde_json::to_vec(&source("other", false)).unwrap();
        fs::write(&path, &bytes).unwrap();
        for _ in 0..2 {
            let reopened = AgentMoveStore::open(root.clone());
            assert!(reopened.dispatch_fenced("room", "agent"));
            assert!(reopened.save_source(source("move", false)).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}

#[test]
fn row2907_a_bad_journal_prevents_cleanup_of_a_neighbouring_archive() {
    let config = DaemonConfig::for_tests();
    let root = config.private_runtime_state_root().join("agent-moves");
    let store = AgentMoveStore::open(root.clone());
    store.save_source(source("done", true)).unwrap();
    let archive = store.artifact_path("done", AgentMoveArtifactKind::Workspace);
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    fs::write(&archive, b"still here").unwrap();
    fs::write(store.record_path("move", "source"), b"{").unwrap();
    let reopened = AgentMoveStore::open(root.clone());
    assert!(reopened.dispatch_fenced("room", "agent"));
    assert_eq!(fs::read(&archive).unwrap(), b"still here");

    // Repair the fixture as the owner, then restart. No stale failure latch remains.
    fs::write(
        store.record_path("move", "source"),
        serde_json::to_vec(&source("move", false)).unwrap(),
    )
    .unwrap();
    let repaired = AgentMoveStore::open(root);
    assert!(repaired.dispatch_fenced("room", "agent"));
    assert!(!repaired.dispatch_fenced("another", "agent"));
    assert!(!archive.exists());
}

#[test]
fn row2907_a_completed_archive_that_cannot_be_removed_does_not_hold_agent_work() {
    let config = DaemonConfig::for_tests();
    let root = config.private_runtime_state_root().join("agent-moves");
    let store = AgentMoveStore::open(root);
    store.save_source(source("done", true)).unwrap();
    let archive = store.artifact_path("done", AgentMoveArtifactKind::Workspace);
    // A nonempty directory makes remove_file fail even as root.
    fs::create_dir_all(&archive).unwrap();
    fs::write(archive.join("keep"), b"keep").unwrap();
    let native = store.artifact_path("done", AgentMoveArtifactKind::Native);
    fs::write(&native, b"native").unwrap();
    let logs = crate::logging::capture::start();
    let app = DaemonApp::bootstrap(config.clone()).unwrap();
    assert!(app.agent_moves.source("done").unwrap().released);
    assert!(!app.agent_moves.dispatch_fenced("room", "agent"));
    app.agent_moves
        .with_admission("room", Some("agent"), None, || Ok(()))
        .unwrap();
    assert_eq!(fs::read(archive.join("keep")).unwrap(), b"keep");
    assert_eq!(fs::read(native).unwrap(), b"native");
    assert!(logs
        .records()
        .iter()
        .any(|line| line.contains("move archive")));
}

#[test]
fn row2907_one_blocked_archive_does_not_prevent_other_finished_cleanup() {
    let config = DaemonConfig::for_tests();
    let root = config.private_runtime_state_root().join("agent-moves");
    let store = AgentMoveStore::open(root.clone());
    let archive = |id| store.artifact_path(id, AgentMoveArtifactKind::Workspace);
    for id in ["a", "b", "c"] {
        store.save_source(source(id, id != "c")).unwrap();
        fs::create_dir_all(store.artifact_root(id)).unwrap();
    }
    fs::create_dir(archive("a")).unwrap();
    fs::write(archive("b"), b"completed").unwrap();
    fs::write(archive("c"), b"pending").unwrap();
    let reopened = AgentMoveStore::open(root);
    assert!(reopened.source("a").unwrap().released);
    assert!(archive("a").is_dir());
    assert!(!archive("b").exists());
    assert_eq!(fs::read(archive("c")).unwrap(), b"pending");
}

#[cfg(unix)]
#[test]
fn row2907_cleanup_does_not_follow_a_link_in_place_of_the_artifact_directory() {
    let config = DaemonConfig::for_tests();
    let root = config.private_runtime_state_root().join("agent-moves");
    let store = AgentMoveStore::open(root.clone());
    store.save_source(source("done", true)).unwrap();
    let other = config.private_runtime_state_root().join("elsewhere");
    fs::create_dir_all(&other).unwrap();
    let file = other.join("workspace.archive");
    fs::write(&file, b"unrelated").unwrap();
    std::os::unix::fs::symlink(&other, store.artifact_root("done")).unwrap();
    let reopened = AgentMoveStore::open(root);
    assert!(reopened.source("done").unwrap().released);
    assert_eq!(fs::read(file).unwrap(), b"unrelated");
}

fn room(app: &mut DaemonApp, workspace: &str) -> crate::agent::AgentInstance {
    crate::app::KernelSessionService::new(app)
        .create_session(crate::session::CreateSessionRequest::new(
            workspace, workspace,
        ))
        .unwrap()
        .1
}

#[test]
fn row2907_a_matching_local_source_identifies_a_torn_home_without_stopping_another_room() {
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let moving = room(&mut app, "moving");
    let other = room(&mut app, "other");
    let store = &app.agent_moves;
    let mut local = source("move", false);
    local.identity.home_kernel_id = local.identity.source_kernel_id.clone();
    local.identity.home_session_id = moving.session_id().into();
    local.identity.home_agent_id = moving.id().into();
    local.session_id = moving.session_id().into();
    local.agent_id = moving.id().into();
    store.save_source(local.clone()).unwrap();
    let damaged = store.record_path("move", "home");
    fs::write(&damaged, b"{").unwrap();
    let reopened = AgentMoveStore::open(store.root.clone());
    assert!(reopened.dispatch_fenced(moving.session_id(), moving.id()));
    assert!(reopened
        .with_admission(moving.session_id(), Some(moving.id()), Some("move"), || Ok(
            ()
        ))
        .is_err());
    assert!(reopened.save_source(local).is_err());
    assert!(!reopened.dispatch_fenced(other.session_id(), other.id()));
    reopened
        .with_admission(other.session_id(), Some(other.id()), None, || Ok(()))
        .unwrap();
    reopened.save_source(source("elsewhere", false)).unwrap();
    assert!(reopened.dispatch_fenced("room", "agent"));
    assert_eq!(fs::read(damaged).unwrap(), b"{");
}

#[test]
fn row2907_an_unidentified_record_cannot_stop_a_new_room_or_clear_an_existing_agent() {
    let config = DaemonConfig::for_tests();
    let root = config.private_runtime_state_root().join("agent-moves");
    let store = AgentMoveStore::open(root);
    let path = store.record_path("unknown", "home");
    fs::write(&path, b"{").unwrap();
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let agent = room(&mut app, "unrelated");
    assert!(!app
        .agent_moves
        .dispatch_fenced(agent.session_id(), agent.id()));
    app.agent_moves
        .with_admission(agent.session_id(), Some(agent.id()), None, || Ok(()))
        .unwrap();
    assert!(app.agent_moves.dispatch_fenced("before", "unknown"));
    assert!(app
        .agent_moves
        .save_source(source("unknown", false))
        .is_err());
    assert_eq!(fs::read(path).unwrap(), b"{");
}

#[test]
fn row2907_an_unrelated_source_cannot_identify_a_different_damaged_move() {
    let config = DaemonConfig::for_tests();
    let root = config.private_runtime_state_root().join("agent-moves");
    let store = AgentMoveStore::open(root.clone());
    store.save_source(source("a", false)).unwrap();
    fs::write(store.record_path("b", "home"), b"{").unwrap();
    let reopened = AgentMoveStore::open(root);
    assert!(reopened.dispatch_fenced("other", "other"));
    assert!(reopened.save_source(source("c", false)).is_err());
}

#[test]
fn row2907_a_torn_source_cannot_revive_an_older_home_or_mask_an_unknown_move() {
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let moving = room(&mut app, "moving");
    let other = room(&mut app, "other");
    let store = &app.agent_moves;
    for (generation, operation) in [(1, "old"), (2, "current")] {
        let mut identity = source(operation, false).identity;
        identity.generation = generation;
        identity.home_kernel_id = identity.source_kernel_id.clone();
        identity.home_agent_id = moving.id().into();
        identity.home_session_id = moving.session_id().into();
        store
            .save_home(HomeMoveOperation {
                identity,
                original_agent: moving.clone(),
                phase: if generation == 1 {
                    HomeMovePhase::RolledBack {
                        reason: "cancelled".into(),
                    }
                } else {
                    HomeMovePhase::Fenced
                },
                revision: 0,
                source_remote: None,
                target_ref: Some("away".into()),
                composition: Default::default(),
            })
            .unwrap();
    }
    fs::write(store.record_path("current", "source"), b"{").unwrap();
    let reopened = AgentMoveStore::open(store.root.clone());
    assert!(reopened.pending().is_empty());
    assert!(reopened.cancelled().is_empty());
    assert!(reopened.settled().is_empty());
    assert!(reopened.dispatch_fenced(moving.session_id(), moving.id()));
    assert!(!reopened.dispatch_fenced(other.session_id(), other.id()));
    assert!(reopened.save_source(source("current", true)).is_err());

    fs::write(store.record_path("unknown", "target"), b"{").unwrap();
    let reopened = AgentMoveStore::open(store.root.clone());
    assert!(reopened.dispatch_fenced(other.session_id(), other.id()));
    assert!(reopened.save_source(source("elsewhere", true)).is_err());
}

#[test]
fn row2907_fresh_leased_agent_can_be_destroyed_and_expired_during_journal_recovery() {
    use crate::app::RemoteLeaseRuntime;
    use crate::config::KernelRuntimeRole;

    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    config.kernel_runtime_role = KernelRuntimeRole::RemoteLeaseWorker;
    config.remote_lease_capacity = Some(4);
    let move_root = config.private_runtime_state_root().join("agent-moves");
    let seed = AgentMoveStore::open(move_root);
    fs::write(seed.record_path("unknown", "home"), b"{").unwrap();

    let mut app = DaemonApp::bootstrap(config).unwrap();

    // 1) A fresh ordinary remote leased agent can be created and explicitly destroyed.
    let lease_destroy = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home-destroy", "session-d", "agent-d", false, "user")
        .unwrap();
    let fresh_destroy = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease_destroy.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent(&fresh_destroy.id)
        .expect("destroying a fresh unrelated leased agent must succeed during journal recovery");
    assert!(app.leased_agents.get(&fresh_destroy.id).is_none());

    // 2) A fresh ordinary remote leased agent can also be cleaned up when its lease expires.
    let lease_expire = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home-expire", "session-e", "agent-e", false, "user")
        .unwrap();
    let fresh_expire = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease_expire.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let expired = RemoteLeaseRuntime::new(&mut app)
        .reconcile_expired_execution_leases(u64::MAX)
        .expect("expiring a fresh unrelated leased agent must succeed during journal recovery");
    assert!(expired.contains(&lease_expire.id));
    assert!(app.leased_agents.get(&fresh_expire.id).is_none());

    // 3) Pre-boot / non-fresh leased backings remain paused until the damaged journal is repaired.
    assert!(app
        .agent_moves
        .retire_backing("leased-agent-preboot")
        .is_err());
    assert!(app
        .agent_moves
        .expire_backing("leased-agent-preboot")
        .is_err());
    assert!(app
        .agent_moves
        .retire_backing_for_agent("session-preboot", "agent-preboot")
        .is_err());
}

#[test]
fn row2907_pre_boot_remote_agent_cannot_recreate_lease_during_unidentified_target_recovery() {
    use crate::app::RemoteLeaseRuntime;
    use crate::config::KernelRuntimeRole;

    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    config.kernel_runtime_role = KernelRuntimeRole::RemoteLeaseWorker;
    config.remote_lease_capacity = Some(4);
    let move_root = config.private_runtime_state_root().join("agent-moves");

    // First boot: a remote agent ("traveller") is leased onto this worker and persists its
    // durable leased-agent binding, as happens when an agent moves onto this machine.
    let pre_boot_leased = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease("home-kernel", "home-room", "traveller", false, "user")
            .unwrap();
        RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap()
    };

    // Cut the worker's move target record in half and restart the worker.
    let seed = AgentMoveStore::open(move_root);
    fs::write(seed.record_path("moved-op", "target"), b"{\"partial\":").unwrap();

    let mut app = DaemonApp::bootstrap(config).unwrap();

    // Home trying to recreate a lease for the pre-boot moved/remote agent must be refused,
    // so it cannot bypass the hold or overwrite the agent's moved binding/workspace.
    let err = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home-kernel", "home-room", "traveller", false, "user")
        .expect_err("pre-boot remote agent must stay held while target move record is unreadable");
    assert!(
        err.to_string().contains("unreadable move record"),
        "expected move-recovery refusal, got: {err}"
    );
    assert!(
        app.leased_agents.get(&pre_boot_leased.id).is_none(),
        "pre-boot leased agent must not be active while target move record is unreadable"
    );

    // A genuinely brand-new remote agent ("fresh-guest") created after boot must still work
    // and clean up cleanly on this worker.
    let fresh_lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home-kernel", "home-room", "fresh-guest", false, "user")
        .expect("a brand-new remote agent must be allowed while target move record is unreadable");
    let fresh_leased = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &fresh_lease.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("creating a genuinely new leased agent must succeed");
    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent(&fresh_leased.id)
        .expect("destroying a genuinely new leased agent must succeed");
}
