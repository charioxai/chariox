// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The parent always follows its children: the end of a child's work is one urgent
//! `child_finished` event that steers a running parent and wakes a parked one.
use super::*;
use crate::durable_state::agent_lifecycle::{Operation, Outcome};

pub(super) struct Kid {
    pub(super) child: String,
    pub(super) child_prompt: crate::session::PromptQueueItem,
    pub(super) child_run: String,
    pub(super) task: crate::durable_state::agent_lifecycle::AgentTaskExecution,
    pub(super) correction: bool,
}

pub(super) struct Family {
    pub(super) runtime: KernelRuntimeState,
    pub(super) room: String,
    pub(super) child_room: String,
    pub(super) parent: String,
    pub(super) parent_run: String,
    pub(super) kids: Vec<Kid>,
    pub(super) _worktree: crate::test_support::TestWorktree,
}

pub(super) struct Team {
    pub(super) runtime: KernelRuntimeState,
    /// The parent's Room, and the child's unless the team works apart.
    pub(super) room: String,
    pub(super) child_room: String,
    pub(super) parent: String,
    pub(super) child: String,
    pub(super) child_prompt: crate::session::PromptQueueItem,
    pub(super) child_run: String,
    pub(super) task: crate::durable_state::agent_lifecycle::AgentTaskExecution,
    pub(super) correction: bool,
    _worktree: crate::test_support::TestWorktree,
}

/// A parent and its child in one room; the child has an active turn and a task, not yet settled.
pub(super) async fn team(label: &str, settle_cancelled: bool, parent_running: bool) -> Team {
    team_with(label, Some(settle_cancelled), parent_running).await
}

/// `settle_cancelled: None` leaves the child working.
pub(super) async fn team_with(
    label: &str,
    settle_cancelled: Option<bool>,
    parent_running: bool,
) -> Team {
    team_of(family(label, 1, settle_cancelled, parent_running).await)
}

/// A parent and its working child in another Room.
pub(super) async fn team_apart(label: &str) -> Team {
    let config = crate::config::DaemonConfig::for_tests();
    team_of(family_from_config(label, 1, None, true, true, true, config).await)
}

fn team_of(family: Family) -> Team {
    let Family {
        runtime,
        room,
        child_room,
        parent,
        mut kids,
        _worktree,
        ..
    } = family;
    let Kid {
        child,
        child_prompt,
        child_run,
        task,
        correction,
    } = kids.remove(0);
    Team {
        runtime,
        room,
        child_room,
        parent,
        child,
        child_prompt,
        child_run,
        task,
        correction,
        _worktree,
    }
}

/// A parent and `children` sub-agents it spawned, each with an active turn and a task.
pub(super) async fn family(
    label: &str,
    children: usize,
    settle_cancelled: Option<bool>,
    parent_running: bool,
) -> Family {
    family_of(label, children, settle_cancelled, parent_running, true).await
}

/// `with_spawn_key: false` makes the children agents a person moved under the parent: they have no spawn key.
pub(super) async fn family_of(
    label: &str,
    children: usize,
    settle_cancelled: Option<bool>,
    parent_running: bool,
    with_spawn_key: bool,
) -> Family {
    family_in(
        label,
        children,
        settle_cancelled,
        parent_running,
        with_spawn_key,
        None,
    )
    .await
}

/// `history_root` keeps the Room's history (and its public projection) on disk, so a test can
/// read a turn back through the history tool.
pub(super) async fn family_with_history_root(
    label: &str,
    children: usize,
    settle_cancelled: Option<bool>,
    parent_running: bool,
    history_root: Option<std::path::PathBuf>,
) -> Family {
    family_in(
        label,
        children,
        settle_cancelled,
        parent_running,
        true,
        history_root,
    )
    .await
}

async fn family_in(
    label: &str,
    children: usize,
    settle_cancelled: Option<bool>,
    parent_running: bool,
    with_spawn_key: bool,
    history_root: Option<std::path::PathBuf>,
) -> Family {
    let mut config = crate::config::DaemonConfig::for_tests();
    if let Some(root) = history_root {
        config = config.with_session_history_root(root);
    }
    family_from_config(
        label,
        children,
        settle_cancelled,
        parent_running,
        with_spawn_key,
        false,
        config,
    )
    .await
}

/// `apart` puts the children in a Room of their own.
async fn family_from_config(
    label: &str,
    children: usize,
    settle_cancelled: Option<bool>,
    parent_running: bool,
    with_spawn_key: bool,
    apart: bool,
    mut config: crate::config::DaemonConfig,
) -> Family {
    let worktree = crate::test_support::TestWorktree::new(label);
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    // Spawning a child needs the parent's live turn.
    crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
    let child_room = if apart {
        crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request().with_alias("apart"))
            .unwrap()
            .0
    } else {
        session.clone()
    };
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            child_room.id(),
            "team-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let mut spawned = Vec::new();
    for index in 0..children {
        let mut request = crate::agent::CreateAgentRequest::new(child_room.id(), "dev-stub")
            .with_alias(if index == 0 {
                "child".to_owned()
            } else {
                format!("child{}", index + 1)
            });
        request = if apart {
            // The delegate is registered below: this service only spawns into the parent's Room.
            request.stall_recovery = true;
            request.with_parent(&parent)
        } else {
            request.with_parent_agent_id(parent.id())
        };
        if with_spawn_key {
            request = request.with_spawn_key(format!("spawn-{label}-{index}"));
        }
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(request)
            .unwrap();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    child_room.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(child.id()),
            )
            .unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .submit_prompt(
                child_room.id(),
                attachment.id(),
                Some(child.id()),
                "do the work",
                Vec::new(),
            )
            .unwrap()
        else {
            panic!("the child starts its prompt")
        };
        spawned.push((child.id().to_owned(), run.id().to_owned(), prompt));
    }
    let parent_run = app
        .providers()
        .get_run_for_agent(session.id(), parent.id())
        .expect("the admitted turn has a run");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let mut kids = Vec::new();
    for (child, child_run, prompt) in spawned {
        if apart {
            let delegate = runtime
                .owned
                .register_room_dispatch_obligation(parent.id(), "delegate", None)
                .unwrap();
            crate::runtime::room_dispatch_registration::spawn_receipt(
                store,
                delegate.as_deref(),
                &runtime.owned.agent_store.get_agent(&child).unwrap(),
            )
            .unwrap();
        }
        let Outcome::Task(begun) = store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: child_room.id().into(),
                agent: child.clone(),
                prompt: prompt.id().into(),
                run: Some(child_run.clone()),
                now: 1,
            })
            .unwrap()
        else {
            panic!("begun")
        };
        let (task, correction) = match settle_cancelled {
            None => (begun, false),
            Some(cancelled) => {
                let Outcome::Settled { task, correction } = store
                    .agent_lifecycle(Operation::Settle {
                        room: child_room.id().into(),
                        agent: child.clone(),
                        prompt: prompt.id().into(),
                        run: child_run.clone(),
                        has_answer: !cancelled,
                        cancelled,
                        now: 2,
                    })
                    .unwrap()
                else {
                    panic!("settled")
                };
                runtime
                    .owned
                    .complete_local_prompt_without_advance(
                        child_room.id(),
                        &child,
                        Some(&child_run),
                    )
                    .unwrap();
                (task, correction)
            }
        };
        kids.push(Kid {
            child,
            child_prompt: prompt,
            child_run,
            task,
            correction,
        });
    }
    if !parent_running {
        // The parent ended its turn and parked on its children.
        runtime
            .owned
            .complete_local_prompt_without_advance(session.id(), parent.id(), Some(parent_run.id()))
            .unwrap();
    }
    Family {
        room: session.id().into(),
        child_room: child_room.id().into(),
        parent: parent.id().into(),
        parent_run: parent_run.id().into(),
        kids,
        runtime,
        _worktree: worktree,
    }
}

pub(super) fn child_finished(
    team: &Team,
) -> Vec<crate::durable_state::agent_lifecycle::InboxEvent> {
    team.runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "child_finished")
        .collect()
}

fn assert_missing_answer_excerpt(team: &Team, payload: &serde_json::Value, reason: &str) {
    let answer = &payload["public_answer"];
    let excerpt = answer["excerpt"]
        .as_str()
        .unwrap_or_else(|| panic!("missing completion excerpt: {payload}"));
    assert!(excerpt.to_lowercase().contains(reason), "{excerpt}");
    assert!(excerpt.contains("chariox.history.turn"), "{excerpt}");
    assert!(excerpt.contains(&team.child), "{excerpt}");
    assert!(excerpt.contains(team.child_prompt.id()), "{excerpt}");
    assert_eq!(answer["agent_id"], team.child.as_str());
    assert_eq!(answer["prompt_id"], team.child_prompt.id());
    assert_eq!(answer["task_id"], team.task.task_id.as_str());
}

#[tokio::test]
async fn a_finished_child_is_one_urgent_event_for_its_parent() {
    let team = team("child-finished-urgent", false, false).await;
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    let events = child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert!(event.urgent, "a finish steers the parent");
    assert_eq!(event.source_id, team.child);
    assert_eq!(event.payload["child_agent_id"], team.child.as_str());
    assert_eq!(event.payload["success"], true);
    assert_eq!(event.payload["outcome"]["kind"], "completed");
    assert_eq!(event.payload["deadline_reached"], false);
    assert_missing_answer_excerpt(&team, &event.payload, "without a text answer");
}

/// A child whose long foreground command the kernel's restart recovery ended (the real
/// recovery step: the command row it left open is closed with the restart reason). Its turn
/// continues, ends, and settles; this is the task that settlement returns.
async fn child_that_continued_after_a_restart(
    label: &str,
) -> (
    Team,
    crate::durable_state::agent_lifecycle::AgentTaskExecution,
    bool,
) {
    let team = team_with(label, None, false).await;
    let open = serde_json::json!({"id": "cargo-ticket", "tool": "Bash", "status": "running"});
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("cargo-ticket".into()),
                    bytes: serde_json::to_vec(&open).unwrap(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    team.runtime
        .flush_provider_history(&team.child_run)
        .await
        .unwrap();
    let prompt = team
        .runtime
        .owned
        .mark_active_prompt_delivery(
            &team.room,
            &team.child,
            team.child_prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(team.child_run.clone()),
            Some("provider-session".into()),
        )
        .unwrap();
    assert!(team
        .runtime
        .owned
        .end_foreground_provider_tools_left_by_restart(&team.room, &team.child, &prompt)
        .unwrap());
    team.runtime
        .flush_provider_history(&team.child_run)
        .await
        .unwrap();
    // The continued turn ends normally, hours later.
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.child, Some(&team.child_run))
        .unwrap();
    let (task, correction) = team
        .runtime
        .owned
        .settle_agent_task(&team.room, &team.child, &prompt, &team.child_run, false)
        .unwrap()
        .expect("the turn settles its task");
    (team, task, correction)
}

// O0 (queue row 372): a restart cut a command of this turn; the turn continued and finished
// hours later. Its outcome is what ended it, not the earlier restart.
#[tokio::test]
async fn a_turn_that_continued_after_a_restart_and_completed_reports_completed() {
    let (team, task, correction) =
        child_that_continued_after_a_restart("child-finished-after-restart").await;
    team.runtime
        .finish_agent_task_settlement(Some((task, correction)), &team.child_prompt)
        .await
        .unwrap();
    let events = child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["success"], true);
    assert_eq!(events[0].payload["outcome"]["kind"], "completed");
}

// O1 (queue row 372): the provider process died mid-turn, no restart. The outcome says so,
// also when an earlier restart had cut a command of the same turn.
#[tokio::test]
async fn a_provider_that_died_after_an_earlier_restart_reports_the_crash() {
    let (team, task, _) =
        child_that_continued_after_a_restart("child-finished-crash-after-restart").await;
    let crash = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::ProviderCrashed,
        true,
        "Provider CLI exited with status 137.",
    );
    team.runtime
        .publish_agent_task_completion(&task, Some(&crash), None)
        .await
        .unwrap();
    let events = child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["outcome"]["kind"], "provider_crashed");
    assert!(events[0].payload["outcome"]["reason"]
        .as_str()
        .unwrap()
        .contains("137"));
}

/// Row 816 review: the kernel stops right after the write that records a finished task's own
/// outcome commits. The restarted kernel's publisher still tells the parent of the task, once.
#[tokio::test]
async fn a_kernel_stop_right_after_a_task_outcome_is_recorded_still_tells_the_parent() {
    recover_task_after_lost_ack("completion", true).await;
}

#[tokio::test]
async fn a_kernel_stop_after_the_peer_turn_still_publishes_the_task_once() {
    recover_task_after_lost_ack("peer_turn_ended", false).await;
}

async fn recover_task_after_lost_ack(kind: &str, recorded_before_stop: bool) {
    use crate::durable_state::agent_lifecycle::faults::TestFaultDir;
    let faults = std::env::temp_dir().join(format!(
        "chariox-stop-after-outcome-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&faults).unwrap();
    let guard = TestFaultDir::set(&faults);
    let team = team("child-finished-stop-after-outcome", false, false).await;
    drop(guard);
    let store = &team.runtime.owned.durable_state_store;
    // Another task is open. Followers hear about this turn before the separate
    // transaction that records the task outcome and its publication claim.
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: "later-turn".into(),
            run: Some(team.child_run.clone()),
            now: 3,
        })
        .unwrap();
    // That write commits and its caller hears it failed, as when the kernel stops right after it.
    std::fs::write(faults.join("drop-ack"), kind).unwrap();
    assert!(team
        .runtime
        .publish_agent_task_completion(&team.task, None, None)
        .await
        .is_err());
    assert_eq!(
        store.agent_task_terminal_recorded(&team.task).unwrap(),
        recorded_before_stop
    );
    assert!(child_finished(&team).is_empty());

    let publisher = {
        let runtime = team.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let told = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while child_finished(&team).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    publisher.abort();
    team.runtime.task_work_settled().await;
    let _ = std::fs::remove_dir_all(&faults);
    assert!(
        told.is_ok(),
        "the parent is told of a task whose outcome was recorded"
    );
    assert!(store.agent_task_terminal_recorded(&team.task).unwrap());
    assert_eq!(child_finished(&team).len(), 1);
}

#[tokio::test]
async fn a_child_stopped_by_its_deadline_says_so() {
    let team = team("child-finished-deadline", true, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let deadline_ms = crate::session::unix_epoch_ms() + 60_000;
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: team.room.clone(),
            agent: team.child.clone(),
            deadline: Some(deadline_ms),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::ReachDeadline {
            room: team.room.clone(),
            agent: team.child.clone(),
            now: deadline_ms + 1,
            stopped: true,
        })
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    let events = child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["deadline_reached"], true, "ORCH-06");
    assert_eq!(events[0].payload["success"], false);
    assert_eq!(events[0].payload["outcome"]["kind"], "cancelled", "ORCH-16");
    assert_missing_answer_excerpt(&team, &events[0].payload, "deadline");
}

#[tokio::test]
async fn provider_failure_reason_reaches_the_parent() {
    let team = team_with("provider-failure-reason", None, true).await;
    let runtime = &team.runtime;
    let parent_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&team.room, &team.parent)
        .expect("the parent has an active run");
    let token = parent_run
        .runtime_mcp_auth_token()
        .expect("parent's tool auth");
    let get_child = || {
        runtime.dispatch_authenticated_runtime_tool_call(
            token,
            crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
            serde_json::json!({"agent": "@child"}),
        )
    };
    let reason = "The selected model refused this request.";
    runtime
        .fail_owned_provider_prompt(&team.room, &team.child_run, reason, true)
        .await
        .unwrap();

    let events = child_finished(&team);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["outcome"]["reason"], reason);
    assert_eq!(events[0].payload["outcome"]["kind"], "model_refused");
    assert!(events[0].payload["finished_at_ms"].as_u64().is_some());
    let child = get_child().await.unwrap();
    assert!(child.ok, "{:?}", child.payload);
    assert_eq!(child.payload["agent"]["state"], "error");
    assert_eq!(
        child.payload["agent"]["failure"]["outcome"]["reason"],
        reason
    );
    assert!(child.payload["agent"]["failure"]["finished_at_ms"]
        .as_u64()
        .is_some());
}

#[tokio::test]
async fn provider_failure_reason_deadline_overrides_the_last_error() {
    let team = team_with("provider-failure-deadline", None, true).await;
    let runtime = &team.runtime;
    runtime
        .fail_owned_provider_prompt(
            &team.room,
            &team.child_run,
            "Connection closed unexpectedly.",
            true,
        )
        .await
        .unwrap();
    let parent_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&team.room, &team.parent)
        .expect("the parent has an active run");
    let token = parent_run
        .runtime_mcp_auth_token()
        .expect("parent's tool auth");
    let get_child = || {
        runtime.dispatch_authenticated_runtime_tool_call(
            token,
            crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
            serde_json::json!({"agent": "@child"}),
        )
    };
    assert_eq!(
        get_child().await.unwrap().payload["agent"]["state"],
        "error"
    );
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: team.room.clone(),
            agent: team.child.clone(),
            deadline: Some(now),
        })
        .unwrap();
    runtime.tick_agent_deadlines(now).await.unwrap();
    let child = get_child().await.unwrap();
    assert_eq!(child.payload["agent"]["state"], "ended (deadline)");
    assert!(child.payload["agent"]["failure"].is_null());
    let listed = runtime
        .dispatch_authenticated_runtime_tool_call(
            token,
            crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL,
            serde_json::json!({}),
        )
        .await
        .unwrap();
    let child = listed.payload["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["alias"] == "child")
        .unwrap();
    assert_eq!(child["state"], "ended (deadline)");
    let session = runtime
        .session_agent_snapshot(&team.room, &team.parent)
        .unwrap()
        .0;
    let activity = runtime.agent_activity_for_session(&session);
    assert_eq!(
        serde_json::to_value(&activity[&team.child]).unwrap()["status"],
        "ended_deadline"
    );
}

#[test]
fn provider_failure_reason_survives_kernel_restart() {
    let root = crate::test_support::TestTempDir::new("provider-failure-restart");
    let mut config =
        crate::config::DaemonConfig::for_tests().with_session_history_root(root.join("history"));
    config.room_agent_tools = true;
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join("events.db").display().to_string());
    config.user_config.credential_vault.path = root.join("vault.json").display().to_string();
    let executor = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let reason = "Connection closed while waiting for the provider.";

    let (room, parent, worktree, ended_at) = executor().block_on(async {
        let Family {
            runtime,
            room,
            parent,
            parent_run,
            kids,
            _worktree,
            ..
        } = family_from_config(
            "provider-failure-cold",
            1,
            None,
            true,
            true,
            false,
            config.clone(),
        )
        .await;
        let kid = &kids[0];
        runtime
            .fail_owned_provider_prompt(&room, &kid.child_run, reason, true)
            .await
            .unwrap();
        let settlement = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&room, &kid.child, kid.child_prompt.id())
            .unwrap()
            .unwrap();
        let ended_at =
            settlement.metadata[crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY].clone();
        runtime
            .owned
            .complete_local_prompt_without_advance(&room, &parent, Some(&parent_run))
            .unwrap()
            .expect("the parent ends its inspection turn before restarting");
        (room, parent, _worktree, ended_at)
    });

    // Stop the first runtime's background tasks as well as dropping its kernel state.
    executor().block_on(async {
        let mut app = DaemonApp::bootstrap(config).unwrap();
        crate::test_support::admit_room_test_turn(&mut app, &room, &parent);
        let parent_run = app.providers().get_run_for_agent(&room, &parent).unwrap();
        let token = parent_run.runtime_mcp_auth_token().unwrap();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let child = runtime
            .dispatch_authenticated_runtime_tool_call(
                token,
                crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
                serde_json::json!({"agent": "@child"}),
            )
            .await
            .unwrap();
        assert!(child.ok, "{:?}", child.payload);
        assert_eq!(child.payload["agent"]["state"], "error");
        assert_eq!(
            child.payload["agent"]["failure"],
            serde_json::json!({
                "outcome": { "kind": "network", "reason": reason, "retryable": true },
                "finished_at_ms": ended_at,
            })
        );
    });
    drop(worktree);
}

#[tokio::test]
async fn a_finish_wakes_a_parked_parent_in_the_same_second() {
    let team = team("child-finished-wake", false, false).await;
    let started = std::time::Instant::now();
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    let event = &child_finished(&team)[0];
    assert!(
        event.attempted_at_ms.is_some(),
        "the parked parent was woken by the finish itself, not by a later sweep: {event:?}"
    );
    assert!(event.prompt_id.is_some(), "{event:?}");
}

#[tokio::test]
async fn a_finish_steers_a_running_parent() {
    let team = team("child-finished-steer", false, true).await;
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    let event = &child_finished(&team)[0];
    assert!(
        event.target_prompt_id.is_some() && event.attempted_at_ms.is_some(),
        "the running parent's turn is the steer target: {event:?}"
    );
}

/// The wake carries the child's report, and the kernel closes the event the parent no longer has to
/// read: the parent finishes on the wake alone, with no inbox read or acknowledgement.
#[tokio::test]
async fn a_finish_wake_carries_the_childs_report_and_closes_its_event() {
    let team = team("child-finished-inline", false, true).await;
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    let event = &child_finished(&team)[0];
    let prompt_id = event.prompt_id.clone().expect("the wake prompt");
    let entries = team
        .runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&team.room, Some(&team.parent))
        .unwrap();
    let wake = entries
        .iter()
        .find(|entry| {
            entry.merge_key.as_deref()
                == Some(crate::history::steering_prompt_merge_key(&prompt_id).as_str())
        })
        .unwrap_or_else(|| panic!("no steered wake row: {entries:?}"));
    for expected in [
        "a sub-agent of yours: a report",
        "\"success\":true",
        &team.task.task_id,
    ] {
        assert!(
            wake.text.contains(expected),
            "missing {expected}: {}",
            wake.text
        );
    }
    assert!(!wake.text.contains("chariox.events.inbox"), "{}", wake.text);
    assert_eq!(event.state, "handled", "{event:?}");
}

/// The steered wake reaches the provider as a user message of the running turn.
/// The kernel must own it in history: otherwise the transcript observer imports
/// that message as an external turn and stores the turn's answer a second time.
#[tokio::test]
async fn a_steering_finish_is_recorded_as_a_kernel_owned_prompt() {
    let team = team("child-finished-steer-history", false, true).await;
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    let event = &child_finished(&team)[0];
    let prompt_id = event.prompt_id.clone().expect("the wake prompt");
    let entries = team
        .runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&team.room, Some(&team.parent))
        .unwrap();
    let steer = entries
        .iter()
        .find(|entry| {
            entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt
                && entry.merge_key.as_deref()
                    == Some(crate::history::steering_prompt_merge_key(&prompt_id).as_str())
        })
        .unwrap_or_else(|| panic!("the steered wake has no kernel-owned prompt row: {entries:?}"));
    assert!(steer.text.starts_with("Inbox: 1 new event"), "{steer:?}");
    assert_ne!(
        steer.prompt_origin,
        Some(crate::session::PromptOrigin::External),
        "{steer:?}"
    );
}

/// The wake is a kernel instruction to the model. The kernel keeps it as a
/// steering row of the parent's turn, but no client projection shows it as
/// something the person wrote; a person's own steer in the same turn stays.
#[tokio::test]
async fn a_steering_finish_is_not_shown_to_clients_as_a_user_prompt() {
    let team = team("child-finished-steer-hidden", false, true).await;
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    let wake = child_finished(&team)[0]
        .prompt_id
        .clone()
        .expect("the wake prompt");
    let wake_row = team
        .runtime
        .owned
        .operational_history_store
        .load_session_events(&team.room, Some(&team.parent))
        .unwrap()
        .into_iter()
        .find(|event| {
            event.metadata.get("merge_key").and_then(|key| key.as_str())
                == Some(crate::history::steering_prompt_merge_key(&wake).as_str())
        })
        .expect("the wake's steering row");
    let turn_prompt = wake_row.prompt_id.clone().expect("the running turn");
    let attachment = wake_row.metadata["source_attachment_id"]
        .as_str()
        .expect("the wake's attachment")
        .to_owned();
    team.runtime
        .owned
        .append_steering_prompt_history(
            &team.room,
            wake_row
                .provider_run_id
                .as_deref()
                .expect("the parent's run"),
            &turn_prompt,
            &attachment,
            &team.parent,
            "person-steer-1",
            "please also check the logs",
            &[],
            crate::session::PromptOrigin::Chariox,
        )
        .unwrap();
    for include_prefetched_content in [false, true] {
        let crate::local::LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
            crate::runtime::history_requests::execute_session_history_outline_request(
                team.runtime.owned.operational_history_store.clone(),
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: team.room.clone(),
                    agent_ids: Some(vec![team.parent.clone()]),
                    latest_prompt_count: Some(4),
                    include_prefetched_content,
                    after_sequence: None,
                    cursor: None,
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected the history outline");
        };
        let text = serde_json::to_string(&agents).unwrap();
        assert!(
            !text.contains("Inbox: at least") && !text.contains(&wake),
            "the kernel's wake shows as a user prompt (prefetch {include_prefetched_content}): {text}"
        );
        assert!(
            text.contains("please also check the logs"),
            "the person's steer is gone (prefetch {include_prefetched_content}): {text}"
        );
    }
}

#[tokio::test]
async fn a_deadline_that_stops_a_working_child_tells_the_parent() {
    let team = team_with("child-finished-deadline-stop", None, false).await;
    let deadline_ms = crate::session::unix_epoch_ms() + 30;
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::SetDeadline {
            room: team.room.clone(),
            agent: team.child.clone(),
            deadline: Some(deadline_ms),
        })
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    team.runtime
        .tick_agent_deadlines(crate::session::unix_epoch_ms())
        .await
        .unwrap();
    let events = child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["deadline_reached"], true);
    assert_eq!(events[0].payload["outcome"]["kind"], "cancelled");
    assert!(events[0].urgent);
    assert_missing_answer_excerpt(&team, &events[0].payload, "cancelled");
}

/// Row 816 review: a deadline that cancels a working child tells its parent, and the child's
/// turn end then reaches the same cancelled task. The parent's blocking call takes the end
/// once, and the parent's inbox gets no second `child_finished` for it.
#[tokio::test]
async fn a_deadline_cancelled_task_its_turn_end_also_reaches_is_announced_once() {
    let team = team_with("child-finished-deadline-once", None, false).await;
    let call = team
        .runtime
        .wait_for_worker(&team.parent, &team.child, "child");
    let deadline_ms = crate::session::unix_epoch_ms() + 30;
    let store = &team.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: team.room.clone(),
            agent: team.child.clone(),
            deadline: Some(deadline_ms),
        })
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    team.runtime
        .tick_agent_deadlines(crate::session::unix_epoch_ms())
        .await
        .unwrap();
    let end = tokio::time::timeout(std::time::Duration::from_secs(5), call)
        .await
        .expect("the call takes the deadline's end")
        .unwrap();
    assert_eq!(end.task.task_id, team.task.task_id);

    // The child's turn ends after the deadline cancelled its task.
    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: team.room.clone(),
            agent: team.child.clone(),
            prompt: team.child_prompt.id().into(),
            run: team.child_run.clone(),
            has_answer: false,
            cancelled: true,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("settled")
    };
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
    );
    let _ = team.runtime.owned.complete_local_prompt_without_advance(
        &team.room,
        &team.child,
        Some(&team.child_run),
    );
    team.runtime
        .finish_agent_task_settlement(Some((task, correction)), &team.child_prompt)
        .await
        .unwrap();
    team.runtime.sweep_agent_lifecycle().await.unwrap();
    let events = child_finished(&team);
    assert!(
        events.is_empty(),
        "the call took the end; the parent's inbox gets no second one: {events:?}"
    );
}

// TL4: a parent's limit ends the parent only; the sub-agent below it keeps working.
#[tokio::test]
async fn a_parents_deadline_leaves_the_working_sub_agent_running() {
    let team = team_with("child-finished-parent-deadline", None, false).await;
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::SetDeadline {
            room: team.room.clone(),
            agent: team.parent.clone(),
            deadline: Some(crate::session::unix_epoch_ms() + 30),
        })
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    team.runtime
        .tick_agent_deadlines(crate::session::unix_epoch_ms())
        .await
        .unwrap();
    assert_ne!(
        team.runtime
            .owned
            .provider_store
            .get_run(&team.child_run)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended,
        "the child's run goes on after its parent's limit ended"
    );
    assert!(
        team.runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&team.room), Some(&team.child))
            .unwrap()
            .iter()
            .any(|task| task.state
                != crate::durable_state::agent_lifecycle::ExecutionState::Cancelled),
        "the child's task was not cancelled"
    );
    assert!(
        team.runtime
            .owned
            .durable_state_store
            .agent_deadline(&team.room, &team.child)
            .unwrap()
            .is_none(),
        "the child has no limit of its own"
    );
}

// A parent's ended deadline stops only the parent: its sub-agent goes on, and work given to the
// sub-agent afterwards is not stopped by the parent's later cleanup passes either.
#[tokio::test]
async fn a_sub_agents_new_work_survives_its_parents_ended_deadline() {
    let team = team_with("child-new-work-after-parent-deadline", None, false).await;
    let runtime = &team.runtime;
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: team.room.clone(),
            agent: team.parent.clone(),
            deadline: Some(crate::session::unix_epoch_ms() + 30),
        })
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    runtime
        .tick_agent_deadlines(crate::session::unix_epoch_ms())
        .await
        .unwrap();
    let parent_receipt = store
        .agent_deadline(&team.room, &team.parent)
        .unwrap()
        .unwrap();
    assert!(parent_receipt.stopped_at_ms.is_some(), "{parent_receipt:?}");
    assert_ne!(
        runtime
            .owned
            .provider_store
            .get_run(&team.child_run)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended,
        "the parent's deadline must not end its sub-agent"
    );

    let attachment = runtime
        .owned
        .attachment_store
        .list_session_attachment_ids(&team.room)
        .into_iter()
        .next()
        .expect("the room has an attachment");
    // The sub-agent is given a prompt, queued in the prompt owner: a test runtime has no
    // provider adapter to launch a turn with.
    let session = runtime.owned.session_store.get_session(&team.room).unwrap();
    runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(
            &session,
            crate::session::PromptQueueItem::new(
                "child-prompt",
                &attachment,
                &team.child,
                "continue",
                crate::session::PromptStatus::Queued,
            ),
            true,
        )
        .unwrap();
    let work = |runtime: &KernelRuntimeState| {
        let session = runtime.owned.session_store.get_session(&team.room).unwrap();
        let (active, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &team.child);
        active.is_some() || !queued.is_empty()
    };
    assert!(work(runtime), "the sub-agent has new work");

    // The scheduler's next tick sees the parent's ended deadline and the child's new work.
    runtime
        .tick_agent_deadlines(crate::session::unix_epoch_ms())
        .await
        .unwrap();
    assert!(
        work(runtime),
        "the parent's old deadline stopped the sub-agent's new work"
    );
}

/// The parent's `child_finished`, read until `done` holds.
async fn child_finished_when(
    runtime: &KernelRuntimeState,
    room: &str,
    parent: &str,
    done: impl Fn(&crate::durable_state::agent_lifecycle::InboxEvent) -> bool,
) -> crate::durable_state::agent_lifecycle::InboxEvent {
    let read = || {
        runtime
            .owned
            .durable_state_store
            .agent_inbox(room, parent, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.kind == "child_finished")
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match read() {
            Some(event) if done(&event) => return event,
            last if std::time::Instant::now() >= until => {
                panic!("child_finished never reached the expected state: {last:?}")
            }
            _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
}

#[tokio::test]
async fn a_finish_while_the_parents_turn_settles_wakes_the_parent_when_it_ends() {
    let family = family("child-finished-settling", 1, Some(false), true).await;
    let kid = &family.kids[0];
    // The parent's turn is settling: its output pump holds the run's lane.
    let lane = family
        .runtime
        .provider_runtime_lanes
        .acquire(&family.parent_run)
        .await;
    let settled = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        family.runtime.finish_agent_task_settlement(
            Some((kid.task.clone(), kid.correction)),
            &kid.child_prompt,
        ),
    )
    .await;
    assert!(
        settled.is_ok(),
        "the child's settlement does not wait for the parent's settling turn"
    );
    settled.unwrap().unwrap();
    // The turn ends; its pump lets the lane go a moment later.
    family
        .runtime
        .owned
        .complete_local_prompt_without_advance(
            &family.room,
            &family.parent,
            Some(&family.parent_run),
        )
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    drop(lane);
    let event = child_finished_when(&family.runtime, &family.room, &family.parent, |event| {
        event.prompt_id.is_some() && event.target_prompt_id.is_none()
    })
    .await;
    assert!(
        !matches!(event.state.as_str(), "pending" | "blocked"),
        "the parked parent is woken with its child's finish: {event:?}"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: the child's settling turn holds the child's run lane,
// and a workflow cancel holding the parked parent's lane waits for the child's lane in
// turn. Waking the parent must not wait for the parent's lane inside the child's settlement.
#[tokio::test]
async fn a_finish_wakes_a_parked_parent_without_waiting_for_its_lane() {
    let family = family("child-finished-parked-lane", 1, Some(false), false).await;
    let kid = &family.kids[0];
    let lane = family
        .runtime
        .provider_runtime_lanes
        .acquire(&family.parent_run)
        .await;
    let settled = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        family.runtime.finish_agent_task_settlement(
            Some((kid.task.clone(), kid.correction)),
            &kid.child_prompt,
        ),
    )
    .await;
    assert!(
        settled.is_ok(),
        "the child's settlement does not wait for its parked parent's run lane"
    );
    settled.unwrap().unwrap();
    drop(lane);
    let event = child_finished_when(&family.runtime, &family.room, &family.parent, |event| {
        event.prompt_id.is_some() && !matches!(event.state.as_str(), "pending" | "blocked")
    })
    .await;
    assert!(event.target_prompt_id.is_none(), "{event:?}");
}

#[tokio::test]
async fn a_cancelled_child_tells_the_parent_once_whichever_route_ends_it() {
    let team = team_with("child-finished-cancelled-once", None, false).await;
    let Outcome::Task(cancelled) = team
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::CancelTask {
            task: team.task.task_id.clone(),
            owner: "local".into(),
            revision: team.task.revision,
        })
        .unwrap()
    else {
        panic!("cancelled")
    };
    // The cancellation cascade stops the turn; its end then settles the task again.
    team.runtime
        .cancel_agent_task_resources(&cancelled)
        .await
        .unwrap();
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.child, Some(&team.child_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((cancelled, false)), &team.child_prompt)
        .await
        .unwrap();
    let events = child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["success"], false);
    assert_eq!(events[0].payload["outcome"]["kind"], "cancelled");
    assert!(events[0].urgent);
    assert_missing_answer_excerpt(&team, &events[0].payload, "cancelled");
}

/// Case H: the owner's cancel of a child's card reached the parent as `child_finished`
/// "cancelled" with an empty reason; every cancel outcome says why.
#[tokio::test]
async fn a_cancelled_childs_finish_says_why() {
    let team = team_with("child-finished-cancel-reason", None, false).await;
    let Outcome::Task(cancelled) = team
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::CancelTask {
            task: team.task.task_id.clone(),
            owner: "local".into(),
            revision: team.task.revision,
        })
        .unwrap()
    else {
        panic!("cancelled")
    };
    assert!(!cancelled.reason.is_empty());
    team.runtime
        .cancel_agent_task_resources(&cancelled)
        .await
        .unwrap();
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.child, Some(&team.child_run))
        .unwrap();
    team.runtime
        .finish_agent_task_settlement(Some((cancelled.clone(), false)), &team.child_prompt)
        .await
        .unwrap();
    let events = child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["outcome"]["kind"], "cancelled");
    assert_eq!(
        events[0].payload["outcome"]["reason"],
        cancelled.reason.as_str(),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_child_turn_cancelled_by_its_provider_says_why() {
    let team = team("child-finished-turn-cancel-reason", true, false).await;
    assert_eq!(
        team.task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
    );
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    let events = child_finished(&team);
    assert_eq!(events.len(), 1, "{events:?}");
    let reason = events[0].payload["outcome"]["reason"]
        .as_str()
        .unwrap_or_default();
    assert!(!reason.is_empty(), "{events:?}");
}

async fn end_kid(family: &Family, kid: &Kid) {
    let store = &family.runtime.owned.durable_state_store;
    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: family.room.clone(),
            agent: kid.child.clone(),
            prompt: kid.child_prompt.id().into(),
            run: kid.child_run.clone(),
            has_answer: true,
            cancelled: false,
            now: 2,
        })
        .unwrap()
    else {
        panic!("settled")
    };
    family
        .runtime
        .owned
        .complete_local_prompt_without_advance(&family.room, &kid.child, Some(&kid.child_run))
        .unwrap();
    family
        .runtime
        .finish_agent_task_settlement(Some((task, correction)), &kid.child_prompt)
        .await
        .unwrap();
}

fn wake_prompts(family: &Family) -> Vec<Option<String>> {
    family
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&family.room, &family.parent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "child_finished")
        .map(|event| event.prompt_id)
        .collect()
}

/// AO-IN-02: workers that finish together reach their parent in one wake. A finish that leaves
/// a sibling working waits a moment for the others instead of waking the parent three times.
#[tokio::test]
async fn children_that_finish_together_wake_their_parent_once() {
    let family = family("child-finished-together", 3, None, false).await;
    for kid in &family.kids {
        end_kid(&family, kid).await;
    }
    let prompts = wake_prompts(&family);
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(
        prompts[0].is_some() && prompts.iter().all(|prompt| *prompt == prompts[0]),
        "one wake carries the three finishes: {prompts:?}"
    );
}

/// A sibling that keeps working does not hold the parent for ever: the window ends.
#[tokio::test]
async fn a_finish_waits_for_its_siblings_only_for_a_moment() {
    let family = family("child-finished-window", 2, None, false).await;
    end_kid(&family, &family.kids[0]).await;
    assert_eq!(wake_prompts(&family), [None], "held for the sibling");
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    let prompts = wake_prompts(&family);
    assert!(
        prompts[0].is_some(),
        "the window ended and woke the parent: {prompts:?}"
    );
}

#[tokio::test]
async fn usage_limit_stop_is_readable_and_messages_wait_for_recovery() {
    for urgent in [false, true] {
        let team = team_with("usage-stop-inbox", None, true).await;
        let runtime = &team.runtime;
        runtime
            .fail_owned_provider_prompt(
                &team.room,
                &team.child_run,
                "Claude StopFailure [rate_limit]: You've hit your weekly limit · resets 4pm (UTC)",
                true,
            )
            .await
            .unwrap();
        let child = runtime.owned.agent_store.get_agent(&team.child).unwrap();
        let stop = child
            .usage_limit_stop()
            .expect("the failed turn records its usage stop");
        let parent_run = runtime
            .owned
            .provider_store
            .get_run_for_agent(&team.room, &team.parent)
            .unwrap();
        let token = parent_run.runtime_mcp_auth_token().unwrap();
        let detail = runtime
            .dispatch_authenticated_runtime_tool_call(
                token,
                crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
                serde_json::json!({"agent":"@child"}),
            )
            .await
            .unwrap();
        assert!(detail.ok, "{:?}", detail.payload);
        assert_eq!(
            detail.payload["agent"]["usage_limit_stop"],
            serde_json::to_value(stop).unwrap()
        );
        let room = runtime.owned.session_store.get_session(&team.room).unwrap();
        let parent_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&room, &team.parent)
            .unwrap();
        let sent = runtime
            .dispatch_authenticated_runtime_tool_call(
                token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({"agent":"@child","origin_prompt_id":parent_prompt.id(),
                "message":"Continue after usage returns", "urgent":urgent}),
            )
            .await
            .unwrap();
        assert!(sent.ok, "{:?}", sent.payload);
        assert_eq!(
            sent.payload["status"],
            if urgent { "undelivered" } else { "queued" }
        );
        assert_eq!(sent.payload["held"], true);
        let sequence = sent.payload["sequence"].as_u64().unwrap();
        for state in [
            stop.state.clone(),
            crate::agent::UsageLimitStopState::Asking,
            crate::agent::UsageLimitStopState::Declined,
        ] {
            let mut waiting = stop.clone();
            waiting.state = state;
            runtime
                .owned
                .agent_store
                .change_usage_limit_stop(&team.child, |_| Some(Some(waiting.clone())))
                .unwrap();
            let result = runtime
                .send_queued_agent_message(&team.room, &team.child, sequence)
                .await;
            let error = match result {
                Err(error) => error,
                Ok(_) => {
                    panic!("Send now must not report Dispatching while usage holds the message")
                }
            };
            assert!(error
                .to_string()
                .contains("Resume the agent or choose another account"));
            let (event, _) = runtime
                .owned
                .durable_state_store
                .agent_inbox_event(sequence)
                .unwrap()
                .unwrap();
            assert_eq!(event.state, "pending");
            assert_eq!(
                runtime
                    .owned
                    .agent_store
                    .get_agent(&team.child)
                    .unwrap()
                    .usage_limit_stop(),
                Some(&waiting)
            );
        }
        runtime
            .owned
            .agent_store
            .change_usage_limit_stop(&team.child, |_| Some(Some(stop.clone())))
            .unwrap();
        runtime
            .deliver_agent_inbox(&team.room, &team.child)
            .await
            .unwrap();
        let (event, _) = runtime
            .owned
            .durable_state_store
            .agent_inbox_event(sequence)
            .unwrap()
            .unwrap();
        assert_eq!(event.state, "pending");
        let room = runtime.owned.session_store.get_session(&team.room).unwrap();
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&room, &team.child)
            .is_none());
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&team.child)
                .unwrap()
                .usage_limit_stop(),
            Some(stop)
        );
    }
}

/// The child's stopped turn is due now, and the child runs on the one adapter these tests can start
/// again: the name it was launched under belongs to no adapter, so its next turn would be refused.
fn child_can_go_on(team: &Team, state: crate::agent::UsageLimitStopState) {
    let agents = &team.runtime.owned.agent_store;
    let stop = agents
        .get_agent(&team.child)
        .unwrap()
        .usage_limit_stop()
        .cloned()
        .unwrap();
    agents
        .set_agent_runtime_profile_with_account_profile(
            &team.child,
            "dev-stub",
            Some("sonnet".to_string()),
            None,
            None,
            crate::provider::ProviderResumeState::default(),
        )
        .unwrap();
    agents
        .change_usage_limit_stop(&team.child, |_| {
            Some(Some(crate::agent::UsageLimitStop {
                provider: "dev-stub".into(),
                account_profile: "default".into(),
                state,
                ..stop
            }))
        })
        .unwrap();
}

/// The account has usage again, but another agent went on a moment ago and the queue holds this
/// one back: an urgent message starts it at once, whether it comes now, already waits, or comes
/// while the scheduler holds the resume. The sender is never told it was not delivered.
#[tokio::test]
async fn an_urgent_message_starts_a_stopped_agent_at_once_when_usage_is_back() {
    for (waits_already, scheduler_holds_it) in [(false, false), (true, false), (false, true)] {
        let team = team_with("usage-back-urgent", None, true).await;
        let runtime = &team.runtime;
        runtime
            .fail_owned_provider_prompt(
                &team.room,
                &team.child_run,
                "Claude StopFailure [rate_limit]: You've hit your weekly limit · resets 4pm (UTC)",
                true,
            )
            .await
            .unwrap();
        let parent_run = runtime
            .owned
            .provider_store
            .get_run_for_agent(&team.room, &team.parent)
            .unwrap();
        let room = runtime.owned.session_store.get_session(&team.room).unwrap();
        let parent_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&room, &team.parent)
            .unwrap();
        let send = || {
            runtime.dispatch_authenticated_runtime_tool_call(
                parent_run.runtime_mcp_auth_token().unwrap(),
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({"agent":"@child","origin_prompt_id":parent_prompt.id(),
                "message":"Look at this first", "urgent":true}),
            )
        };
        let has_turn = || {
            let room = runtime.owned.session_store.get_session(&team.room).unwrap();
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&room, &team.child)
                .is_some()
        };
        if waits_already {
            let sent = send().await.unwrap();
            assert_eq!(sent.payload["held"], true, "{:?}", sent.payload);
            assert!(!has_turn());
        }

        let now = crate::session::unix_epoch_ms();
        child_can_go_on(
            &team,
            crate::agent::UsageLimitStopState::Armed { at_ms: now },
        );
        let stopped = runtime.owned.agent_store.get_agent(&team.child).unwrap();
        let account = &stopped.usage_limit_stop().unwrap().account_profile;
        runtime.owned.resume_pace_for(
            stopped.owner_user_id(),
            stopped.provider(),
            account,
            |pace| pace.claimed(now),
        );
        if waits_already {
            for send in runtime.tick_usage_limit_stops(now).await.unwrap() {
                send.await.unwrap();
            }
        } else {
            let sends = &runtime.owned.usage_limit_sends;
            if scheduler_holds_it {
                sends.lock().unwrap().insert(team.child.clone());
            }
            let child = runtime.owned.agent_store.get_agent(&team.child).unwrap();
            let scheduler = async {
                if scheduler_holds_it {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    runtime.end_resume_send(&child);
                }
            };
            let (sent, ()) = tokio::join!(send(), scheduler);
            let sent = sent.unwrap();
            assert!(sent.ok, "{:?}", sent.payload);
            assert_ne!(sent.payload["status"], "undelivered", "{:?}", sent.payload);
            assert_ne!(sent.payload["held"], true, "{:?}", sent.payload);
        }
        assert!(
            has_turn(),
            "waits_already={waits_already} scheduler_holds_it={scheduler_holds_it}"
        );
        assert!(matches!(
            runtime
                .owned
                .agent_store
                .get_agent(&team.child)
                .unwrap()
                .usage_limit_stop()
                .map(|stop| stop.state.clone()),
            Some(crate::agent::UsageLimitStopState::Resuming { sent: true, .. })
        ));
    }
}

/// A resume can start a turn that is over before the sender of an urgent message looks. The agent no
/// longer waits for usage then: the message starts its next turn, and the sender is not told it waits.
#[tokio::test]
async fn an_urgent_message_goes_to_an_agent_whose_resumed_turn_already_ended() {
    let team = team_with("usage-back-turn-ended", None, true).await;
    let runtime = &team.runtime;
    runtime
        .fail_owned_provider_prompt(
            &team.room,
            &team.child_run,
            "Claude StopFailure [rate_limit]: You've hit your weekly limit · resets 4pm (UTC)",
            true,
        )
        .await
        .unwrap();
    let parent_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&team.room, &team.parent)
        .unwrap();
    let room = runtime.owned.session_store.get_session(&team.room).unwrap();
    let parent_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&room, &team.parent)
        .unwrap();
    let child = runtime.owned.agent_store.get_agent(&team.child).unwrap();
    // The scheduler is sending the resume when the message arrives.
    runtime
        .owned
        .usage_limit_sends
        .lock()
        .unwrap()
        .insert(team.child.clone());
    let began = crate::session::unix_epoch_ms();
    let send = runtime.dispatch_authenticated_runtime_tool_call(
        parent_run.runtime_mcp_auth_token().unwrap(),
        crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
        serde_json::json!({"agent":"@child","origin_prompt_id":parent_prompt.id(),
        "message":"Look at this first", "urgent":true}),
    );
    let scheduler = async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let now = crate::session::unix_epoch_ms();
        child_can_go_on(
            &team,
            crate::agent::UsageLimitStopState::Resuming {
                since_ms: now,
                sent: true,
            },
        );
        runtime.end_resume_send(&child);
    };
    let (sent, ()) = tokio::join!(send, scheduler);
    let sent = sent.unwrap();
    assert!(sent.ok, "{:?}", sent.payload);
    assert_ne!(sent.payload["status"], "undelivered", "{:?}", sent.payload);
    assert_ne!(sent.payload["held"], true, "{:?}", sent.payload);
    let child = runtime.owned.agent_store.get_agent(&team.child).unwrap();
    assert!(
        child
            .last_prompt_sent_at_ms()
            .is_some_and(|started_ms| started_ms >= began),
        "{:?}",
        sent.payload
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_helper_results_mark_parent_on_idle_wake_and_leave_running_owner_turn_intact() {
    use crate::runtime::state::owner_consent::OwnerConsent;

    // 1. Urgent steer into active owner turn (child_finished): reading or receiving a helper's
    //    report during an already-running owner turn is information and leaves OwnerAgentInTurn.
    for guest_helper in [true, false] {
        let team = team_with(
            if guest_helper {
                "helper-steer-guest"
            } else {
                "helper-steer-owner"
            },
            None,
            true,
        )
        .await;
        if guest_helper {
            let mut child = team
                .runtime
                .owned
                .agent_store
                .get_agent(&team.child)
                .unwrap();
            child.set_works_for_a_guest(true);
            team.runtime.owned.agent_store.write().restore_agent(child);
        }
        assert_eq!(
            team.runtime.owner_consent_of_agent(&team.parent),
            OwnerConsent::OwnerAgentInTurn
        );
        team.runtime
            .owned
            .complete_local_prompt_without_advance(&team.room, &team.child, Some(&team.child_run))
            .unwrap();
        let (settled, _) = team
            .runtime
            .owned
            .settle_agent_task(
                &team.room,
                &team.child,
                &team.child_prompt,
                &team.child_run,
                false,
            )
            .unwrap()
            .expect("settled child task");
        team.runtime
            .announce_child_finished(&settled, None, Some(&serde_json::json!({"answer": "done"})))
            .await
            .unwrap();
        let inbox = team
            .runtime
            .owned
            .durable_state_store
            .agent_inbox(&team.room, &team.parent, 0)
            .unwrap();
        let finished = inbox
            .iter()
            .find(|e| e.kind == "child_finished" && e.source_id == team.child)
            .expect("child_finished event");
        assert_eq!(
            finished.payload["for_a_guest"] == true,
            guest_helper,
            "child_finished for_a_guest mark"
        );
        assert_eq!(
            team.runtime.owner_consent_of_agent(&team.parent),
            OwnerConsent::OwnerAgentInTurn,
            "steer into running owner turn guest_helper={guest_helper}"
        );
    }

    // 2. Idle parent wake (child_finished after parent's spawning turn ended): guest helper wakes
    //    parent as Guest; owner's own helper wakes parent as OwnerAgentAutonomous.
    for (guest_helper, expected) in [
        (true, OwnerConsent::Guest),
        (false, OwnerConsent::OwnerAgentAutonomous),
    ] {
        let team = team_with(
            if guest_helper {
                "helper-idle-guest"
            } else {
                "helper-idle-owner"
            },
            None,
            false,
        )
        .await;
        if guest_helper {
            let mut child = team
                .runtime
                .owned
                .agent_store
                .get_agent(&team.child)
                .unwrap();
            child.set_works_for_a_guest(true);
            team.runtime.owned.agent_store.write().restore_agent(child);
        }
        team.runtime
            .owned
            .complete_local_prompt_without_advance(&team.room, &team.child, Some(&team.child_run))
            .unwrap();
        let (settled, _) = team
            .runtime
            .owned
            .settle_agent_task(
                &team.room,
                &team.child,
                &team.child_prompt,
                &team.child_run,
                false,
            )
            .unwrap()
            .expect("settled child task");
        team.runtime
            .announce_child_finished(&settled, None, Some(&serde_json::json!({"answer": "done"})))
            .await
            .unwrap();
        assert_eq!(
            team.runtime.owner_consent_of_agent(&team.parent),
            expected,
            "idle wake guest_helper={guest_helper}"
        );
    }

    // 3. child_blocked and inbox read during an active owner turn: reading or receiving a helper's
    //    report never changes the running owner turn's origin or rights.
    for guest_helper in [true, false] {
        let team = team_with(
            if guest_helper {
                "helper-blocked-guest"
            } else {
                "helper-blocked-owner"
            },
            None,
            true,
        )
        .await;
        if guest_helper {
            let mut child = team
                .runtime
                .owned
                .agent_store
                .get_agent(&team.child)
                .unwrap();
            child.set_works_for_a_guest(true);
            team.runtime.owned.agent_store.write().restore_agent(child);
        }
        let Outcome::Task(blocked_task) = team
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Block {
                task: team.task.task_id.clone(),
                prompt: team.child_prompt.id().into(),
                reason: "needs help".into(),
            })
            .unwrap()
        else {
            panic!("expected blocked task");
        };
        team.runtime
            .announce_blocked_task(&blocked_task)
            .await
            .unwrap();
        let inbox = team
            .runtime
            .owned
            .durable_state_store
            .agent_inbox(&team.room, &team.parent, 0)
            .unwrap();
        let blocked_ev = inbox
            .iter()
            .find(|e| e.kind == "child_blocked" && e.source_id == team.child)
            .expect("child_blocked event");
        assert_eq!(
            blocked_ev.payload["for_a_guest"] == true,
            guest_helper,
            "child_blocked for_a_guest mark"
        );
        // Verify running owner turn keeps OwnerAgentInTurn after child_blocked steer AND after
        // direct inbox read (`read_agent_inbox`).
        assert_eq!(
            team.runtime.owner_consent_of_agent(&team.parent),
            OwnerConsent::OwnerAgentInTurn,
            "child_blocked steer guest_helper={guest_helper}"
        );
        let read = team
            .runtime
            .read_agent_inbox(&team.room, &team.parent, None, &serde_json::json!({}))
            .unwrap();
        let _ = (blocked_ev, read);
        assert_eq!(
            team.runtime.owner_consent_of_agent(&team.parent),
            OwnerConsent::OwnerAgentInTurn,
            "inbox read guest_helper={guest_helper}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_rights_follow_turn_starter_not_inbox_reads_including_after_restart() {
    use crate::local::{LocalDaemonRequest, PersonContactsCommand, PersonContactsRequest};
    use crate::runtime::state::owner_consent::OwnerConsent;

    let fam = family("turn-origin-report-order", 1, None, true).await;
    let kid = &fam.kids[0];
    let runtime = &fam.runtime;
    let room = &fam.room;
    let parent = &fam.parent;
    let parent_run = &fam.parent_run;

    // Mark the helper as working for a guest (as when spawned during an earlier guest turn).
    {
        let mut child = runtime.owned.agent_store.get_agent(&kid.child).unwrap();
        child.set_works_for_a_guest(true);
        runtime.owned.agent_store.write().restore_agent(child);
    }

    let session = runtime.owned.session_store.get_session(room).unwrap();
    let owner_attachment = runtime
        .owned
        .attachment_store
        .write()
        .attach(
            &mut runtime.owned.session_store.write(),
            crate::attachment::AttachRequest::new(
                room,
                "owner-turn-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ),
        )
        .unwrap();
    let guest_attachment = runtime
        .owned
        .attachment_store
        .write()
        .attach(
            &mut runtime.owned.session_store.write(),
            crate::attachment::AttachRequest::for_user(
                room,
                "guest-turn-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                "guest-user",
            ),
        )
        .unwrap();
    let reach = runtime
        .reach_caller_for_run(parent_run)
        .expect("parent reach");
    let contacts_list = LocalDaemonRequest::PersonContacts(PersonContactsRequest {
        command: PersonContactsCommand::List {
            query: None,
            limit: None,
            offset: None,
        },
    });

    let start_turn = |id: &str, attachment_id: &str| {
        let _ = runtime
            .owned
            .complete_local_prompt_without_advance(room, parent, Some(parent_run));
        let session = runtime.owned.session_store.get_session(room).unwrap();
        let prompt = crate::session::PromptQueueItem::new(
            id,
            attachment_id,
            parent,
            id,
            crate::session::PromptStatus::Queued,
        );
        let outcome = runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, false)
            .unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("expected started turn for {id}");
        };
        runtime
            .owned
            .note_provider_run_turn_started(room, parent, &prompt);
    };

    // 1. Guest helper queues a report to parent.
    let report = crate::durable_state::agent_lifecycle::occurrence(
        room,
        parent,
        &kid.child,
        "helper-report-1",
        "message",
        serde_json::json!({
            "message": "Neutral helper report",
            "sender_agent_id": kid.child,
            "for_a_guest": true,
        }),
    );
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(report))
        .unwrap();

    // 2. Owner writes (starts an owner turn on parent).
    start_turn("owner-turn-1", owner_attachment.id());
    assert_eq!(
        runtime.owner_consent_of_agent(parent),
        OwnerConsent::OwnerAgentInTurn
    );

    // 3. Parent reads the guest helper's report from its inbox during the owner turn.
    let inbox_view = runtime
        .read_agent_inbox(room, parent, None, &serde_json::json!({}))
        .unwrap();
    assert!(
        inbox_view.to_string().contains("Neutral helper report"),
        "expected report in inbox: {inbox_view}"
    );

    // 4. Owner's request works immediately after reading the report.
    assert_eq!(
        runtime.owner_consent_of_agent(parent),
        OwnerConsent::OwnerAgentInTurn,
        "reading a guest helper's report must not change the running owner turn"
    );
    assert!(
        runtime
            .authorize_guest_turn_reach_request(&reach.id, &contacts_list, false)
            .is_ok(),
        "owner request must succeed after reading a guest helper report"
    );
    assert!(
        runtime
            .authorize_guest_tool_for_agent(
                parent,
                room,
                "chariox.messages.send",
                &serde_json::json!({})
            )
            .is_ok(),
        "owner MCP tool must succeed after reading a guest helper report"
    );

    // 5. A fresh owner turn works too, and leaves idle back at OwnerAgentAutonomous.
    start_turn("owner-turn-2", owner_attachment.id());
    assert_eq!(
        runtime.owner_consent_of_agent(parent),
        OwnerConsent::OwnerAgentInTurn
    );
    assert!(
        runtime
            .authorize_guest_turn_reach_request(&reach.id, &contacts_list, false)
            .is_ok(),
        "fresh owner turn must have full owner rights"
    );
    runtime
        .owned
        .complete_local_prompt_without_advance(room, parent, Some(parent_run))
        .unwrap();
    assert_eq!(
        runtime.owner_consent_of_agent(parent),
        OwnerConsent::OwnerAgentAutonomous,
        "idle after an owner turn must not retain any guest mark"
    );

    // 6. A guest turn is refused as wanted, and a wake started by a guest helper while idle is
    //    also a guest turn.
    start_turn("guest-turn-1", guest_attachment.id());
    assert_eq!(runtime.owner_consent_of_agent(parent), OwnerConsent::Guest);
    let err = runtime
        .authorize_guest_turn_reach_request(&reach.id, &contacts_list, false)
        .expect_err("guest turn must refuse owner-only contacts");
    assert!(
        err.to_string()
            .contains("A guest asked for this. It is done as soon as the owner asks for it."),
        "unexpected error: {err}"
    );

    // Finish the guest turn; idle keeps the guest mark across a simulated hot-reload handover.
    runtime
        .owned
        .complete_local_prompt_without_advance(room, parent, Some(parent_run))
        .unwrap();
    assert_eq!(runtime.owner_consent_of_agent(parent), OwnerConsent::Guest);
    let current_run = runtime.owned.provider_store.get_run(parent_run).unwrap();
    assert!(current_run.took_guest_words_since_owner_turn());
    let handover_json =
        serde_json::to_string(&crate::hot_reload::RunIdentity::of(&current_run)).unwrap();
    let restored: crate::hot_reload::RunIdentity = serde_json::from_str(&handover_json).unwrap();
    assert!(restored.into_run().took_guest_words_since_owner_turn());

    // 7. After restart/handover, a fresh owner turn clears the guest mark and works, even after
    //    reading another guest helper report; then a guest helper waking an idle parent starts a
    //    guest turn and is refused.
    start_turn("owner-turn-after-restart", owner_attachment.id());
    assert_eq!(
        runtime.owner_consent_of_agent(parent),
        OwnerConsent::OwnerAgentInTurn,
        "fresh owner turn after restart must clear guest mark"
    );
    assert!(
        !runtime
            .owned
            .provider_store
            .get_run(parent_run)
            .unwrap()
            .took_guest_words_since_owner_turn(),
        "provider run guest flag must be cleared on fresh owner turn"
    );
    assert!(
        runtime
            .authorize_guest_turn_reach_request(&reach.id, &contacts_list, false)
            .is_ok(),
        "owner request after restart must succeed"
    );

    // End the owner turn so parent is idle, then let the guest helper finish and wake parent.
    runtime
        .owned
        .complete_local_prompt_without_advance(room, parent, Some(parent_run))
        .unwrap();
    runtime
        .owned
        .complete_local_prompt_without_advance(room, &kid.child, Some(&kid.child_run))
        .unwrap();
    let (settled, _) = runtime
        .owned
        .settle_agent_task(room, &kid.child, &kid.child_prompt, &kid.child_run, false)
        .unwrap()
        .expect("settled child task");
    runtime
        .announce_child_finished(&settled, None, Some(&serde_json::json!({"answer": "done"})))
        .await
        .unwrap();
    assert_eq!(
        runtime.owner_consent_of_agent(parent),
        OwnerConsent::Guest,
        "a turn started by a guest helper's wake must be a guest turn"
    );
    assert!(
        runtime
            .authorize_guest_turn_reach_request(&reach.id, &contacts_list, false)
            .is_err(),
        "guest-helper-started wake turn must refuse owner-only contacts"
    );

    // And a fresh owner turn right after that guest-helper wake recovers full owner rights again.
    start_turn("owner-turn-after-helper-wake", owner_attachment.id());
    assert_eq!(
        runtime.owner_consent_of_agent(parent),
        OwnerConsent::OwnerAgentInTurn
    );
    assert!(
        runtime
            .authorize_guest_turn_reach_request(&reach.id, &contacts_list, false)
            .is_ok(),
        "fresh owner turn after guest-helper wake must have full owner rights"
    );
    let _ = session;
}
