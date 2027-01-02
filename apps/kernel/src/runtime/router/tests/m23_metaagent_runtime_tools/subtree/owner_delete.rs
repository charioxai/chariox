// Row 314: an owner's agent deletes agents of its Room that are not its own children, as the owner can:
// the agent and everything below it go, running or not, and the result lists them.

use super::*;
use crate::agent::AgentState;

fn names(list: &serde_json::Value) -> Vec<String> {
    let mut found = list
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            entry["alias"]
                .as_str()
                .or_else(|| entry["agent"]["alias"].as_str())
                .unwrap()
                .to_owned()
        })
        .collect::<Vec<_>>();
    found.sort();
    found
}

async fn exists(world: &World, who: &str) -> bool {
    world
        .app
        .lock()
        .await
        .agents()
        .get_agent(&world.ids[who])
        .is_ok()
}

async fn working(world: &World, who: &str) {
    world
        .app
        .lock()
        .await
        .agents()
        .set_agent_state(&world.ids[who], AgentState::Working)
        .unwrap();
}

/// The world launches a provider turn for a, b and peer, so they run. An ended subtree is made of
/// agents that never started one: top -> {f1, f2 -> {g}}.
async fn ended_subtree(world: &mut World) {
    let mut app = world.app.lock().await;
    let mut ids: Vec<(&'static str, String)> = Vec::new();
    for (alias, parent) in [
        ("top", None),
        ("f1", Some("top")),
        ("f2", Some("top")),
        ("g", Some("f2")),
    ] {
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&world.room, "dev-stub").with_alias(alias),
            )
            .unwrap();
        if let Some(parent) = parent {
            let parent = ids
                .iter()
                .find(|(name, _)| *name == parent)
                .unwrap()
                .1
                .clone();
            app.agents()
                .set_parent_agent(agent.id(), Some(crate::agent::AgentRef::local(parent)))
                .unwrap();
        }
        ids.push((alias, agent.id().to_owned()));
    }
    drop(app);
    for (alias, id) in ids {
        world.ids.insert(alias, id);
    }
}

#[test]
fn a_peer_deletes_an_ended_agent_that_is_not_its_child_with_everything_below_it() {
    run_large_stack_async_test("owner-delete-peer", peer_deletes_ended_subtree);
}

async fn peer_deletes_ended_subtree() {
    let mut world = world("owner-delete-peer").await;
    ended_subtree(&mut world).await;
    // peer is not above top: before this, only a parent could delete an agent.
    let result = room_command(
        &world,
        "peer",
        &format!("agent delete {}", world.ids["top"]),
    )
    .await;
    assert!(result.ok, "{result:?}");
    let response = &result.payload["response"];
    assert_eq!(response["type"], "AgentDestroyed", "{result:?}");
    assert_eq!(
        names(&response["deleted"]),
        ["f1", "f2", "g", "top"],
        "{result:?}"
    );
    assert!(
        response["deleted"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["running"] == false),
        "none of them runs: {result:?}"
    );
    for gone in ["top", "f1", "f2", "g"] {
        assert!(!exists(&world, gone).await, "{gone} is deleted");
    }
    for stays in ["a", "b", "d", "s", "peer"] {
        assert!(exists(&world, stays).await, "{stays} stays");
    }
}

#[test]
fn an_agent_never_deletes_itself_or_an_agent_of_another_room() {
    run_large_stack_async_test("owner-delete-scope", scope_is_the_callers_room);
}

async fn scope_is_the_callers_room() {
    let world = world("owner-delete-scope").await;
    let own = room_command(
        &world,
        "peer",
        &format!("agent delete {}", world.ids["peer"]),
    )
    .await;
    assert!(!own.ok, "{own:?}");
    assert!(error_text(&own).contains("cannot delete itself"), "{own:?}");
    let other_room = room_command(&world, "q", &format!("agent delete {}", world.ids["b"])).await;
    assert!(!other_room.ok, "{other_room:?}");
    for stays in ["a", "b", "d", "s", "peer"] {
        assert!(exists(&world, stays).await, "{stays} stays");
    }
}

#[test]
fn an_agent_deletes_a_running_agent_it_did_not_create_with_its_subtree() {
    run_large_stack_async_test("owner-delete-parity", parity_delete_is_the_owners_delete);
}

async fn parity_delete_is_the_owners_delete() {
    let world = world("owner-delete-parity").await;
    working(&world, "b").await;
    working(&world, "d").await;
    // peer did not create b and b runs: the owner's own delete takes it with everything below it.
    let result = room_command(&world, "peer", &format!("agent delete {}", world.ids["b"])).await;
    assert!(result.ok, "{result:?}");
    let response = &result.payload["response"];
    assert_eq!(response["type"], "AgentDestroyed", "{result:?}");
    let listed = response["deleted"].as_array().unwrap();
    assert_eq!(names(&response["deleted"]), ["b", "d"], "{result:?}");
    assert!(
        listed.iter().all(|entry| entry["running"] == true),
        "the result names the running agents it stops: {result:?}"
    );
    for gone in ["b", "d"] {
        assert!(!exists(&world, gone).await, "{gone} is deleted");
    }
    for stays in ["a", "s", "peer"] {
        assert!(exists(&world, stays).await, "{stays} stays");
    }
}

#[test]
fn an_agent_never_deletes_an_agent_above_it() {
    run_large_stack_async_test("owner-delete-above", never_deletes_above);
}

async fn never_deletes_above() {
    let world = world("owner-delete-above").await;
    let above = room_command(&world, "b", &format!("agent delete {}", world.ids["a"])).await;
    assert!(!above.ok, "{above:?}");
    assert!(error_text(&above).contains("above you"), "{above:?}");
    for stays in ["a", "b", "d", "s", "peer"] {
        assert!(exists(&world, stays).await, "{stays} stays");
    }
}

#[test]
fn an_agent_of_another_owner_is_never_deleted() {
    run_large_stack_async_test("owner-delete-foreign-owner", foreign_owner_refused);
}

async fn foreign_owner_refused() {
    let world = world("owner-delete-foreign-owner").await;
    let foreign = {
        let mut app = world.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&world.room, "dev-stub")
                    .with_alias("guest-agent")
                    .with_owner_user_id("another-owner"),
            )
            .unwrap()
            .id()
            .to_owned()
    };
    let refused = room_command(&world, "peer", &format!("agent delete {foreign}")).await;
    assert!(!refused.ok, "{refused:?}");
    assert!(error_text(&refused).contains("own owner"), "{refused:?}");
    assert!(world.app.lock().await.agents().get_agent(&foreign).is_ok());
}

#[test]
fn finished_cleanup_preserves_active_cross_room_descendant_and_ancestors() {
    run_large_stack_async_test(
        "finished-cleanup-cross-room",
        finished_cleanup_mixed_cross_room_tree,
    );
}

async fn finished_cleanup_mixed_cross_room_tree() {
    let mut world = world("finished-cleanup-cross-room").await;
    let (top, done_leaf, mid, done_branch, cross_busy, cross_idle) = {
        let mut app = world.app.lock().await;
        let spawn =
            |app: &mut crate::app::DaemonApp, room: &str, alias: &str, parent: Option<&str>| {
                let agent = crate::app::KernelSessionService::new(app)
                    .spawn_agent(
                        crate::agent::CreateAgentRequest::new(room, "dev-stub").with_alias(alias),
                    )
                    .unwrap();
                if let Some(parent_id) = parent {
                    app.agents()
                        .set_parent_agent(
                            agent.id(),
                            Some(crate::agent::AgentRef::local(parent_id.to_string())),
                        )
                        .unwrap();
                }
                agent.id().to_owned()
            };
        let top = spawn(&mut app, &world.room, "top", None);
        let done_leaf = spawn(&mut app, &world.room, "done-leaf", Some(&top));
        let mid = spawn(&mut app, &world.room, "mid", Some(&top));
        let done_branch = spawn(&mut app, &world.room, "done-branch", Some(&top));
        let cross_busy = spawn(&mut app, &world.other_room, "cross-busy", Some(&mid));
        let cross_idle = spawn(
            &mut app,
            &world.other_room,
            "cross-idle",
            Some(&done_branch),
        );

        // Admit an active prompt on cross_busy in Room 2.
        let other_session = app
            .session_state_store()
            .get_session(&world.other_room)
            .unwrap();
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-cross-busy",
            "att-other",
            &cross_busy,
            "working in room 2",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_state_owner()
            .submit_prepared_prompt(&other_session, prompt, false)
            .unwrap();
        (top, done_leaf, mid, done_branch, cross_busy, cross_idle)
    };
    for (k, v) in [
        ("top", top.clone()),
        ("done-leaf", done_leaf.clone()),
        ("mid", mid.clone()),
        ("done-branch", done_branch.clone()),
        ("cross-busy", cross_busy.clone()),
        ("cross-idle", cross_idle.clone()),
    ] {
        world.ids.insert(k, v);
    }

    // Dry-run previews what would go and deletes nothing.
    let preview = room_command(
        &world,
        "peer",
        &format!("agent delete {top} --finished --dry-run"),
    )
    .await;
    assert!(preview.ok, "{preview:?}");
    let p_resp = &preview.payload["response"];
    assert_eq!(p_resp["type"], "FinishedAgentsDeleted", "{preview:?}");
    assert_eq!(p_resp["dry_run"], true);
    assert_eq!(
        names(&p_resp["deleted"]),
        ["cross-idle", "done-branch", "done-leaf"],
        "{preview:?}"
    );
    assert_eq!(
        names(&p_resp["kept"]),
        ["cross-busy", "mid", "top"],
        "{preview:?}"
    );
    for all in [
        "top",
        "done-leaf",
        "mid",
        "done-branch",
        "cross-busy",
        "cross-idle",
    ] {
        assert!(exists(&world, all).await, "dry-run must not delete {all}");
    }

    // Real --finished cleanup deletes only finished subtrees and keeps active cross-Room chain.
    let applied = room_command(&world, "peer", &format!("agent delete {top} --finished")).await;
    assert!(applied.ok, "{applied:?}");
    let a_resp = &applied.payload["response"];
    assert_eq!(a_resp["type"], "FinishedAgentsDeleted", "{applied:?}");
    assert_eq!(
        names(&a_resp["deleted"]),
        ["cross-idle", "done-branch", "done-leaf"],
        "{applied:?}"
    );
    assert_eq!(
        names(&a_resp["kept"]),
        ["cross-busy", "mid", "top"],
        "{applied:?}"
    );
    for gone in ["done-leaf", "done-branch", "cross-idle"] {
        assert!(!exists(&world, gone).await, "{gone} should be deleted");
    }
    for kept in ["top", "mid", "cross-busy"] {
        assert!(exists(&world, kept).await, "{kept} should be kept");
    }
}

#[test]
fn atomic_fence_blocks_cross_room_prompt_and_child_spawn_during_teardown() {
    run_large_stack_async_test(
        "finished-cleanup-atomic-fence",
        atomic_fence_blocks_cross_room_admission,
    );
}

async fn atomic_fence_blocks_cross_room_admission() {
    let mut world = world("finished-cleanup-atomic-fence").await;
    let (top, cross_idle) = {
        let mut app = world.app.lock().await;
        let top = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&world.room, "dev-stub").with_alias("froot"),
            )
            .unwrap()
            .id()
            .to_owned();
        let cross_idle = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&world.other_room, "dev-stub")
                    .with_alias("fchild"),
            )
            .unwrap()
            .id()
            .to_owned();
        app.agents()
            .set_parent_agent(
                &cross_idle,
                Some(crate::agent::AgentRef::local(top.clone())),
            )
            .unwrap();
        (top, cross_idle)
    };
    world.ids.insert("froot", top.clone());
    world.ids.insert("fchild", cross_idle.clone());

    // During the teardown window (after fence closes, before destroy_subtree deletes nodes),
    // Room 2 attempts to admit a prompt to `fchild` and spawn a grandchild under `fchild`.
    // Both must be refused cleanly by the atomic fence rather than admitted and then destroyed.
    let prompts_for_hook = world.router.runtime_state.prompt_state_owner_for_test();
    let other_room_session = world
        .app
        .lock()
        .await
        .session_state_store()
        .get_session(&world.other_room)
        .unwrap();
    let cross_for_hook = cross_idle.clone();
    let other_room_for_hook = world.other_room.clone();
    let runtime_for_hook = world.router.runtime_state.clone();
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hook_ran_clone = hook_ran.clone();

    crate::runtime::state::agent_finished_cleanup::install_before_teardown_hook(
        move |deleted, kept| {
            assert_eq!(deleted.len(), 2, "both root and cross-room child planned");
            assert!(kept.is_empty(), "none kept");
            let prompt = crate::session::PromptQueueItem::new(
                "prompt-race-room2",
                "att-race",
                &cross_for_hook,
                "late prompt during teardown",
                crate::session::PromptStatus::Queued,
            );
            let prompt_err = prompts_for_hook
                .submit_prepared_prompt(&other_room_session, prompt, false)
                .expect_err("prompt admitted to fenced cross-Room descendant must be rejected");
            assert!(
                prompt_err.to_string().contains("being deleted"),
                "unexpected prompt refusal: {prompt_err}"
            );
            let spawn_err = runtime_for_hook
                .spawn_agent_for_test(
                    crate::agent::CreateAgentRequest::new(&other_room_for_hook, "dev-stub")
                        .with_parent_agent_id(&cross_for_hook),
                )
                .expect_err("child spawn under fenced cross-Room descendant must be rejected");
            assert!(
                spawn_err.to_string().contains("being deleted"),
                "unexpected spawn refusal: {spawn_err}"
            );
            hook_ran_clone.store(true, std::sync::atomic::Ordering::SeqCst);
        },
    );

    let result = room_command(&world, "peer", &format!("agent delete {top} --finished")).await;
    assert!(result.ok, "{result:?}");
    assert!(
        hook_ran.load(std::sync::atomic::Ordering::SeqCst),
        "teardown race hook must have executed"
    );
    assert!(!exists(&world, "froot").await, "froot should be deleted");
    assert!(!exists(&world, "fchild").await, "fchild should be deleted");
    assert!(
        !world
            .router
            .runtime_state
            .prompt_state_owner_for_test()
            .is_fenced_for_deletion(&cross_idle),
        "fence must be cleared after deletion completes"
    );
}

#[test]
fn finished_cleanup_preserves_agent_with_scheduled_wake_after_turn_ends() {
    run_large_stack_async_test(
        "finished-cleanup-scheduled-wake",
        finished_cleanup_preserves_scheduled_wake,
    );
}

async fn finished_cleanup_preserves_scheduled_wake() {
    use crate::durable_state::agent_lifecycle::{AgentWake, ExecutionState, Operation, Outcome};

    let mut world = world("finished-cleanup-scheduled-wake").await;
    let (top, mid, wdone, wtimer) = {
        let mut app = world.app.lock().await;
        let top = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&world.room, "dev-stub").with_alias("wroot"),
            )
            .unwrap()
            .id()
            .to_owned();
        let mid = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&world.room, "dev-stub").with_alias("wmid"),
            )
            .unwrap()
            .id()
            .to_owned();
        let wdone = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&world.room, "dev-stub").with_alias("wdone"),
            )
            .unwrap()
            .id()
            .to_owned();
        let wtimer = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&world.other_room, "dev-stub")
                    .with_alias("wtimer"),
            )
            .unwrap()
            .id()
            .to_owned();
        app.agents()
            .set_parent_agent(&mid, Some(crate::agent::AgentRef::local(top.clone())))
            .unwrap();
        app.agents()
            .set_parent_agent(&wdone, Some(crate::agent::AgentRef::local(top.clone())))
            .unwrap();
        app.agents()
            .set_parent_agent(&wtimer, Some(crate::agent::AgentRef::local(mid.clone())))
            .unwrap();
        (top, mid, wdone, wtimer)
    };
    world.ids.insert("wroot", top.clone());
    world.ids.insert("wmid", mid.clone());
    world.ids.insert("wdone", wdone.clone());
    world.ids.insert("wtimer", wtimer.clone());

    let store = world.app.lock().await.durable_state_store();
    let armed_at_ms = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            owner: "owner".into(),
            room: world.other_room.clone(),
            agent: wtimer.clone(),
            prompt: "p-timer".into(),
            run: Some("run-timer".into()),
            now: armed_at_ms,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: "p-timer".into(),
            prompt: "p-timer".into(),
            wake: AgentWake {
                id: "wake-heartbeat".into(),
                task_id: "p-timer".into(),
                room_id: world.other_room.clone(),
                agent_id: wtimer.clone(),
                registration_id: "completion-wake-heartbeat".into(),
                kind: "timer".into(),
                label: "timer wake-heartbeat".into(),
                state: String::new(),
                created_at_ms: armed_at_ms,
                verified_at_ms: Some(armed_at_ms),
                // Use a real future wall-clock due time so background lifecycle sweeps triggered
                // by sibling agent deletion do not treat the timer as overdue and fire it.
                next_due_ms: Some(armed_at_ms + 3_600_000),
                interval_ms: Some(3_600_000),
                command: vec![],
                match_text: None,
                matched_at_ms: None,
                pid: None,
                exit_code: None,
                summary: String::new(),
                detail: serde_json::Value::Null,
                fire_count: 0,
                missed_fires: 0,
                last_fired_at_ms: None,
                last_sequence: None,
                last_delivery: None,
                last_delivered_at_ms: None,
                last_acknowledged_at_ms: None,
                alerted_sequence: None,
                for_a_guest: false,
            },
        })
        .unwrap();
    let Outcome::Settled { task, .. } = store
        .agent_lifecycle(Operation::Settle {
            room: world.other_room.clone(),
            agent: wtimer.clone(),
            prompt: "p-timer".into(),
            run: "run-timer".into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("timer turn did not settle");
    };
    assert_eq!(task.state, ExecutionState::Done);
    assert!(
        store
            .agent_unfinished_tasks(&world.other_room, Some(&wtimer))
            .unwrap()
            .is_empty(),
        "completed turn has no unfinished tasks"
    );
    assert!(
        store
            .agent_unread_inbox(&world.other_room, &wtimer, 0, i64::MAX as u64, None)
            .unwrap()
            .is_empty(),
        "completed turn has no unread inbox events before timer fires"
    );

    let applied = room_command(&world, "peer", &format!("agent delete {top} --finished")).await;
    assert!(applied.ok, "{applied:?}");
    let resp = &applied.payload["response"];
    assert_eq!(names(&resp["deleted"]), ["wdone"], "{applied:?}");
    assert_eq!(
        names(&resp["kept"]),
        ["wmid", "wroot", "wtimer"],
        "{applied:?}"
    );
    let kept_reasons: std::collections::BTreeMap<&str, &str> = resp["kept"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["alias"].as_str().unwrap(),
                entry["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(kept_reasons.get("wtimer"), Some(&"scheduled wake"));
    assert_eq!(
        kept_reasons.get("wmid"),
        Some(&"has active descendant `wtimer`")
    );
    assert_eq!(
        kept_reasons.get("wroot"),
        Some(&"has active descendant `wmid`")
    );
    assert!(!exists(&world, "wdone").await, "wdone should be deleted");
    for kept in ["wroot", "wmid", "wtimer"] {
        assert!(exists(&world, kept).await, "{kept} should be kept");
    }
    let wake_after = store
        .agent_wakes(Some(&world.other_room), Some(&wtimer))
        .unwrap();
    assert_eq!(wake_after.len(), 1);
    assert_eq!(
        wake_after[0].state, "scheduled",
        "scheduled wake must survive finished cleanup"
    );

    // Row 777: `wmid` hears that `wtimer`'s turn ended though its timer goes on, and answers that
    // notice in a turn of its own.
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let mut app = world.app.lock().await;
            let active = app
                .sessions()
                .get_session(&world.room)
                .unwrap()
                .active_prompt_for_agent(&mid)
                .map(|prompt| prompt.id().to_owned());
            let task = store
                .agent_tasks(Some(&world.room), Some(&mid))
                .unwrap()
                .into_iter()
                .find(|task| active.as_ref() == Some(&task.prompt_id));
            if let Some((task, run)) = task.and_then(|task| {
                let run = task.provider_run_id.clone()?;
                Some((task, run))
            }) {
                store
                    .agent_lifecycle(Operation::Settle {
                        room: world.room.clone(),
                        agent: mid.clone(),
                        prompt: task.prompt_id,
                        run,
                        has_answer: true,
                        cancelled: false,
                        now: crate::session::unix_epoch_ms(),
                    })
                    .unwrap();
                app.prompt_owner_complete_active_prompt_only(&world.room, &mid)
                    .unwrap();
                return;
            }
            drop(app);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the parent hears of the ended turn");

    // Once the scheduled wake is cancelled in a successor turn, finished cleanup deletes the tree.
    store
        .agent_lifecycle(Operation::Begin {
            owner: "owner".into(),
            room: world.other_room.clone(),
            agent: wtimer.clone(),
            prompt: "p-cancel".into(),
            run: Some("run-cancel".into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::CancelWake {
            id: "wake-heartbeat".into(),
            task: "p-cancel".into(),
            prompt: Some("p-cancel".into()),
            pending: false,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: world.other_room.clone(),
            agent: wtimer.clone(),
            prompt: "p-cancel".into(),
            run: "run-cancel".into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let after_cancel =
        room_command(&world, "peer", &format!("agent delete {top} --finished")).await;
    assert!(after_cancel.ok, "{after_cancel:?}");
    assert_eq!(
        names(&after_cancel.payload["response"]["deleted"]),
        ["wmid", "wroot", "wtimer"],
        "{after_cancel:?}"
    );
    for gone in ["wroot", "wmid", "wtimer"] {
        assert!(!exists(&world, gone).await, "{gone} should now be deleted");
    }
}
