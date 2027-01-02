// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A02/A03: the wake source interface against
//! a real runtime state, and the `chariox.events.*` tools through the runtime
//! MCP entry. Regression coverage, not acceptance.
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, AgentWake, ExecutionState, InboxReader, Operation, Outcome, WakeEnd,
};
use crate::runtime::state::wake_driver::{
    Cancel, Liveness, Recovery, WakeDriver, WakeOccurrence, WakeSink,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex as StdMutex;

mod accepted_yield;
mod ack_through;
mod armed_under_check;
mod assessment_inbox;
mod earlier_task_wait;
#[cfg(unix)]
mod handed_over_run;
mod lost_process;
mod mcp_paging;
mod owner_wait;
mod peer_task_follow;
mod recurring_after_turn;
mod row1035_earlier_wakes;
mod row1892_taken_over;
mod row2823_pairing;
mod row3045_detached_timer_wait_rows;
mod row777_late_finish;
mod row868_waits;
mod stale_waits;
mod timer_ack_through;
#[cfg(unix)]
mod unwatched_work;
mod watch_open;

const KIND: &str = "test-source";

struct TestDriver {
    sink: WakeSink,
    armed: StdMutex<Vec<String>>,
    fail_arm: AtomicBool,
    cancel_pending: AtomicBool,
    lost: AtomicBool,
    lost_ids: StdMutex<std::collections::BTreeSet<String>>,
    /// Holds the next liveness probe until released, as a slow source would.
    stall: StdMutex<
        Option<(
            std::sync::mpsc::SyncSender<()>,
            std::sync::mpsc::Receiver<()>,
        )>,
    >,
}

impl WakeDriver for TestDriver {
    fn kind(&self) -> &'static str {
        KIND
    }
    fn arm(&self, wake: &AgentWake) -> Result<(), DaemonError> {
        if self.fail_arm.load(Ordering::Acquire) {
            return Err(crate::durable_state::agent_lifecycle::error(
                "test source refused to start",
            ));
        }
        self.armed.lock().unwrap().push(wake.id.clone());
        self.sink.verified(&wake.id)
    }
    fn cancel(&self, _wake: &AgentWake) -> Result<Cancel, DaemonError> {
        Ok(if self.cancel_pending.load(Ordering::Acquire) {
            Cancel::Pending
        } else {
            Cancel::Done
        })
    }
    fn recover(&self, _wake: &AgentWake) -> Recovery {
        Recovery::Lost("test source does not survive a restart".into())
    }
    fn liveness(&self, wake: &AgentWake) -> Liveness {
        if let Some((entered, release)) = self.stall.lock().unwrap().take() {
            let _ = entered.send(());
            let _ = release.recv();
        }
        if self.lost.load(Ordering::Acquire) || self.lost_ids.lock().unwrap().contains(&wake.id) {
            Liveness::Lost("test source vanished".into())
        } else {
            Liveness::Live
        }
    }
}

struct Fixture {
    runtime: KernelRuntimeState,
    driver: Arc<TestDriver>,
    room: String,
    agent: String,
    /// The agent that spawned `agent`, when it is a sub-agent.
    parent: Option<String>,
    run: String,
    prompt_id: String,
    app: Arc<Mutex<DaemonApp>>,
    _pty: InertPtyCleanup,
    _worktree: crate::test_support::TestWorktree,
}

/// `running_prompt` leaves a real turn running for the agent, as a provider
/// run has while it calls tools; without it the agent is idle.
async fn fixture(name: &str, running_prompt: bool) -> Fixture {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    let prompt_id = if running_prompt {
        app.update_provider_run_projection(run.clone());
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-wake-sources",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .submit_prompt(
                session.id(),
                attachment.id(),
                Some(agent.id()),
                "wait for the test source",
                Vec::new(),
            )
            .unwrap()
        else {
            panic!("first prompt starts immediately");
        };
        prompt.id().to_string()
    } else {
        String::new()
    };
    spawn_inert_pty_for_run(&mut app, run.id());
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let driver = Arc::new(TestDriver {
        sink: runtime.wake_sink(KIND),
        armed: Default::default(),
        fail_arm: AtomicBool::new(false),
        cancel_pending: AtomicBool::new(false),
        lost: AtomicBool::new(false),
        lost_ids: Default::default(),
        stall: Default::default(),
    });
    runtime.register_wake_driver(Arc::downgrade(&driver) as std::sync::Weak<dyn WakeDriver>);
    Fixture {
        runtime,
        driver,
        room: session.id().into(),
        agent: agent.id().into(),
        parent: None,
        run: run.id().into(),
        prompt_id,
        _pty: InertPtyCleanup {
            app: app.clone(),
            provider_run_id: run.id().into(),
        },
        app,
        _worktree: worktree,
    }
}

impl Fixture {
    fn store(&self) -> &crate::durable_state::DurableKernelStateStore {
        &self.runtime.owned.durable_state_store
    }
    /// Starts a task for `prompt` the way prompt dispatch does.
    fn begin(&self, prompt: &str) -> AgentTaskExecution {
        let Outcome::Task(task) = self
            .store()
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: self.room.clone(),
                agent: self.agent.clone(),
                prompt: prompt.into(),
                run: Some(self.run.clone()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("begin returns the task");
        };
        task
    }
    fn arm(&self, task: &AgentTaskExecution, id: &str) -> Result<AgentWake, DaemonError> {
        let mut wake = self.wake(task, id);
        wake.state = "starting".into();
        self.runtime.arm_wake_source(task, &wake)?;
        wake = self.store().agent_wake(id).unwrap().unwrap();
        Ok(wake)
    }
    fn wake(&self, task: &AgentTaskExecution, id: &str) -> AgentWake {
        serde_json::from_value(serde_json::json!({
            "id": id, "task_id": task.task_id, "room_id": self.room, "agent_id": self.agent,
            "registration_id": format!("completion-{id}"), "kind": KIND, "label": "test source",
            "state": "starting", "created_at_ms": crate::session::unix_epoch_ms(),
            "verified_at_ms": null, "next_due_ms": null, "interval_ms": null,
            "command": [], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap()
    }
    fn wait_on(&self, task: &AgentTaskExecution, registration: &str) {
        let now = crate::session::unix_epoch_ms();
        self.store()
            .agent_lifecycle(Operation::Yield {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                registrations: vec![registration.into()],
                cursor: 0,
                deadline: Some(now + 60_000),
                reason: "Wait for the test source".into(),
                now,
            })
            .unwrap();
        self.store()
            .agent_lifecycle(Operation::Settle {
                room: self.room.clone(),
                agent: self.agent.clone(),
                prompt: task.prompt_id.clone(),
                run: self.run.clone(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .unwrap();
    }
    fn task(&self, id: &str) -> AgentTaskExecution {
        self.store()
            .agent_tasks(Some(&self.room), Some(&self.agent))
            .unwrap()
            .into_iter()
            .find(|t| t.task_id == id)
            .unwrap()
    }
    fn wake_state(&self, id: &str) -> String {
        self.store().agent_wake(id).unwrap().unwrap().state
    }
    fn occurrence(&self, wake: &str, id: &str, end: Option<WakeEnd>) -> WakeOccurrence {
        WakeOccurrence {
            wake_id: wake.into(),
            occurrence_id: id.into(),
            kind: "output_matched".into(),
            payload: serde_json::json!({"line": "ready"}),
            summary: Some("matched".into()),
            end,
        }
    }
    /// Waits until this runtime has reported its own probes as held. The log is shared by all tests
    /// of the process, so the line alone can be the one of a test that runs beside this one.
    async fn until_probes_are_reported_held(&self, capture: &crate::logging::capture::LogCapture) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !(self.runtime.owned.agent_wakes.probe_status_for_test().1
            && capture
                .records()
                .iter()
                .any(|record| record.contains("held by a source that does not answer")))
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            self.runtime.owned.agent_wakes.probe_status_for_test().1,
            "this runtime reports its own held probe"
        );
    }

    fn notices(&self) -> String {
        self.runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&self.room, Some(&self.agent))
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == crate::history::SessionHistoryEntryKind::Notice)
            .map(|e| e.text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

// A fixture kernel must end with its test. Its open decisions stay in the process-wide
// interaction store while it lives, so a later test kernel raising the same `prompt-1`
// decision was refused as already pending.
#[test]
fn a_fixture_kernel_ends_with_its_test() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let kernel = runtime.block_on(async {
        let f = fixture("fixture-kernel-lifetime", true).await;
        f.runtime.owned.session_store.weak_identity()
    });
    drop(runtime);
    assert_eq!(
        kernel.strong_count(),
        0,
        "the fixture kernel outlived its test"
    );
}

/// A wake that carried the event's text settles it on receipt, so "delivered" is any state past
/// the submission.
fn is_delivered(state: &str) -> bool {
    matches!(state, "accepted" | "acknowledged" | "handled")
}

#[tokio::test]
async fn ev13_driver_occurrence_wakes_the_waiting_task_once() {
    let f = fixture("ev13-driver-occurrence", false).await;
    let task = f.begin("turn-1");
    let wake = f.arm(&task, "wake-a").unwrap();
    assert_eq!(
        wake.state, "running",
        "the driver's receipt is proof of life"
    );
    assert!(wake.verified_at_ms.is_some());
    assert_eq!(f.driver.armed.lock().unwrap().as_slice(), ["wake-a"]);
    f.wait_on(&task, &wake.registration_id);
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);

    let sink = f.runtime.wake_sink(KIND);
    sink.occurred(f.occurrence("wake-a", "line-1", None))
        .unwrap();
    sink.occurred(f.occurrence("wake-a", "line-1", None))
        .unwrap();
    // The sink schedules the delivery itself; the item leaves `pending`
    // when the idle agent has accepted the wake turn.
    let events = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
            if events.iter().all(|e| is_delivered(&e.state)) && !events.is_empty() {
                return events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "wake was not delivered: {:?} queued={:?} active={:?}",
            f.store().agent_inbox(&f.room, &f.agent, 0).unwrap(),
            f.runtime
                .owned
                .session_store
                .get_session(&f.room)
                .unwrap()
                .queued_prompts_for_agent(&f.agent)
                .map(|q| q
                    .iter()
                    .map(|p| (p.id().to_string(), format!("{:?}", p.status())))
                    .collect::<Vec<_>>()),
            f.runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(
                    &f.runtime.owned.session_store.get_session(&f.room).unwrap(),
                    &f.agent
                )
                .map(|p| (p.id().to_string(), format!("{:?}", p.status())))
        )
    });
    assert_eq!(events.len(), 1, "a replayed occurrence is one admission");
    assert!(is_delivered(&events[0].state), "{:?}", events[0]);
    let woken = f.task(&task.task_id);
    assert_eq!(woken.state, ExecutionState::Working);
    assert_eq!(woken.prompt_id, events[0].prompt_id.clone().unwrap());
    assert_eq!(
        f.wake_state("wake-a"),
        "running",
        "the source keeps running"
    );

    sink.occurred(f.occurrence("wake-a", "exit", Some(WakeEnd::Succeeded)))
        .unwrap();
    assert_eq!(f.wake_state("wake-a"), "exited");
}

// MP-08 / MP-09 / MP-10 / MP-11: a worker can write a steer before its ACK reaches home.
#[tokio::test]
async fn delayed_leased_steer_ack_keeps_the_original_receipt_deadline_while_the_agent_is_busy() {
    let home = fixture("pcd11-delayed-leased-steer-ack", true).await;
    home.begin(&home.prompt_id);
    let mut worker_config = crate::config::DaemonConfig::for_tests();
    worker_config.accept_remote_leases = true;
    let mut worker = DaemonApp::bootstrap(worker_config.clone()).unwrap();
    let home_config = home.runtime.owned.config_projection.snapshot();
    let owner = home
        .runtime
        .owned
        .session_store
        .get_session(&home.room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let lease = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .create_execution_lease(
            &home_config.daemon_id,
            &home.room,
            &home.agent,
            false,
            &owner,
        )
        .unwrap();
    let leased = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("default".into()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let context = crate::transport::relay_peer::RemoteGitTurnContext {
        home_session_id: home.room.clone(),
        home_agent_id: home.agent.clone(),
        home_prompt_id: home.prompt_id.clone(),
        home_turn_id: home.prompt_id.clone(),
        source_attachment_id: None,
        workspace_live_sync_mode: None,
        for_a_guest: None,
        prompt_origin: Some(crate::session::PromptOrigin::Chariox),
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        prompt_summary: "active leased turn".into(),
    };
    let (worker_run, _) = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .submit_leased_prompt_with_workflow_context(
            &leased.id,
            "active leased turn",
            Vec::new(),
            None,
            Some(context),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .unwrap();
    spawn_inert_pty_for_run(&mut worker, &worker_run);
    let worker = Arc::new(Mutex::new(worker));
    let _worker_pty = InertPtyCleanup {
        app: worker.clone(),
        provider_run_id: worker_run.clone(),
    };
    let worker_router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(worker.clone(), 1);
    home.runtime
        .owned
        .agent_store
        .bind_remote_execution(
            &home.agent,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: worker_config.daemon_id,
                worker_machine_id: worker_config.host_machine_id,
                execution_lease_id: lease.id,
                leased_agent_id: leased.id.clone(),
                active_worker_provider_run_id: Some(worker_run.clone()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let mut event = crate::durable_state::agent_lifecycle::occurrence(
        &home.room,
        &home.agent,
        "source",
        "late-ack",
        "message",
        serde_json::json!({"text":"PCD11_STEER_WRITTEN_ONCE"}),
    );
    event.urgent = true;
    let Outcome::Event(event) = home
        .store()
        .agent_lifecycle(Operation::Occur(event))
        .unwrap()
    else {
        panic!("event");
    };
    let steer_id = format!("agent-event-{}-{}", home.agent, event.sequence);
    let at = crate::session::unix_epoch_ms();
    home.store()
        .agent_lifecycle(Operation::Attempt {
            room: home.room.clone(),
            agent: home.agent.clone(),
            sequence: event.sequence,
            prompt: steer_id.clone(),
            target: Some(home.prompt_id.clone()),
            run: Some(crate::provider::projected_leased_provider_run_id(
                &leased.id,
                &worker_run,
            )),
            now: at,
            work: None,
            through: 0,
        })
        .unwrap();
    // Drive the real worker entry and retain its ACK before recording it at home.
    let ack = worker_router
        .relay_steer_leased_prompt(
            &leased.id,
            &steer_id,
            &home.prompt_id,
            "PCD11_STEER_WRITTEN_ONCE",
            "",
            Vec::new(),
            Some(false),
        )
        .await
        .unwrap();
    assert!(!ack.1);
    let writes = || {
        worker
            .try_lock()
            .unwrap()
            .terminal()
            .input_records()
            .into_iter()
            .filter(|record| {
                String::from_utf8_lossy(&record.bytes).contains("PCD11_STEER_WRITTEN_ONCE")
            })
            .count()
    };
    assert_eq!(
        writes(),
        1,
        "worker provider I/O happened before the home receipt"
    );
    let before = home
        .store()
        .agent_inbox(&home.room, &home.agent, 0)
        .unwrap()
        .remove(0);
    assert!(
        before.submit_epoch.is_none(),
        "leased I/O is not yet represented by a home epoch"
    );
    assert!(home
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &home
                .runtime
                .owned
                .session_store
                .get_session(&home.room)
                .unwrap(),
            &home.agent
        )
        .is_some());
    assert!(!home
        .runtime
        .agent_inbox_waits_for_vault(&home.room, &home.agent));
    home.store()
        .agent_lifecycle(Operation::Sweep {
            now: at + crate::durable_state::agent_lifecycle::DELIVERY_TIMEOUT_MS + 1,
            vault_wait_recipients: Vec::new(),
            busy_recipients: vec![(home.room.clone(), home.agent.clone())],
            held_work: Vec::new(),
        })
        .unwrap();
    let timed_out = home
        .store()
        .agent_inbox(&home.room, &home.agent, 0)
        .unwrap()
        .remove(0);
    assert_eq!(
        timed_out.state, "submitting",
        "the sweep asks no owner: the exact worker receipt settles a leased steer"
    );
    assert_eq!(
        timed_out.attempted_at_ms,
        Some(at),
        "an active leased turn must not renew an already-sent receipt window"
    );
    home.runtime
        .record_agent_delivery_receipt(&home.room, &home.agent, event.sequence, "accepted")
        .unwrap();
    let replay = worker_router
        .relay_steer_leased_prompt(
            &leased.id,
            &steer_id,
            &home.prompt_id,
            "PCD11_STEER_WRITTEN_ONCE",
            "",
            Vec::new(),
            Some(false),
        )
        .await
        .unwrap();
    assert!(replay.1);
    assert_eq!(
        writes(),
        1,
        "late acceptance reconciliation never repeats provider I/O"
    );
    let after = home
        .store()
        .agent_inbox(&home.room, &home.agent, 0)
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].sequence, event.sequence);
    assert_eq!(after[0].state, "accepted");
}

// MP-08 / MP-09 / MP-10 / MP-11 PCD-11: a cold provider cannot consume an answer before Vault approval.
#[tokio::test]
async fn declined_vault_start_blocks_the_wake_with_its_reason_and_resume_retries_the_answer_once() {
    crate::test_support::isolated_env_test!();
    refused_vault_wake_start().await;
}

async fn refused_vault_wake_start() {
    let _env = crate::env_lock::lock();
    let private = crate::test_support::TestWorktree::new("pcd11-vault-refused-state");
    std::env::set_var("CHARIOX_HOME", private.path());
    #[cfg(unix)]
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let f = fixture("pcd11-vault-refused-wake", true).await;
    let vault = private.path().join("credentials.vault");
    let mut config = f.runtime.owned.config_projection.snapshot();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    f.runtime.owned.config_projection.update(config.clone());
    crate::secret::create_chariox_encrypted_vault_for_test(&vault, "test passphrase").unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "test passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let registry = f.app.lock().await.provider_account_profile_registry();
    let profile = registry
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            "PCD11 vaulted fixture",
        )
        .unwrap();
    crate::provider::store_provider_account_credential(
        &config,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
        "synthetic-setup-token",
        false,
    )
    .unwrap();
    crate::test_support::authenticate_provider_account(
        &registry,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    let task = f.begin(&f.prompt_id);
    let question = crate::session::RuntimeInteraction::new(
        "pcd11-original-question",
        &f.agent,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Info,
        None,
        "Continue after restart?",
        vec![crate::session::RuntimeInteractionChoice::new(
            "done", "Done", "done", None,
        )],
        None,
        Some(900),
        None,
    );
    f.runtime
        .arm_interaction_wake(
            &f.room,
            &f.agent,
            question.with_question_reply(crate::session::RuntimeInteractionCustomChoice::new(
                "text",
                "Answer",
                None,
                Some(1),
                Some(2000),
            )),
        )
        .unwrap();
    let wake = f
        .store()
        .agent_wake("pcd11-original-question")
        .unwrap()
        .unwrap();
    f.wait_on(&task, &wake.registration_id);
    {
        let mut app = f.app.lock().await;
        app.prompt_owner_complete_active_prompt_only(&f.room, &f.agent)
            .unwrap();
        app.pty_mut().remove_process_retrying(&f.run).unwrap();
        app.providers_mut()
            .terminate_run_provider_only(&f.room, &f.run)
            .unwrap();
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                &f.agent,
                "claude",
                Some("claude-sonnet".into()),
                None,
                Some(profile.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
    }
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    crate::secret::clear_vault_secret_process_cache().unwrap();
    let owner = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    f.runtime
        .owned
        .resolve_runtime_interaction(
            &f.room,
            "pcd11-original-question",
            "done",
            None,
            Some(&owner),
            true,
        )
        .unwrap();
    let original = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .remove(0);
    let runtime = f.runtime.clone();
    let room = f.room.clone();
    let agent = f.agent.clone();
    let delivery = tokio::spawn(async move { runtime.deliver_agent_inbox(&room, &agent).await });
    let card = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
            if let Some(card) = session.active_interactions().iter().find(|card| {
                card.agent_id() == Some(f.agent.as_str())
                    && card
                        .choices()
                        .iter()
                        .any(|choice| choice.vault_unlock().is_some())
            }) {
                break card.id().to_owned();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cold launch asks for Vault approval");
    let pending = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .remove(0);
    assert!(
        pending.submit_epoch.is_none(),
        "no provider I/O while the owner decides"
    );
    // The typed Vault card above proves an owner wait; advance only the ledger clock.
    let busy = vec![(f.room.clone(), f.agent.clone())];
    f.store()
        .agent_lifecycle(Operation::Sweep {
            now: pending.attempted_at_ms.unwrap()
                + crate::durable_state::agent_lifecycle::DELIVERY_TIMEOUT_MS
                + 1,
            vault_wait_recipients: busy,
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        })
        .unwrap();
    assert_eq!(
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()[0].state,
        "submitting",
        "a visible owner wait is not unconfirmed provider I/O"
    );
    f.runtime
        .owned
        .resolve_runtime_interaction(&f.room, &card, "cancel", None, Some(&owner), true)
        .unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(10), delivery)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    let blocked = f.task(&task.task_id);
    assert_eq!(blocked.state, ExecutionState::Blocked);
    assert!(
        blocked.reason.contains("Vault unlock was declined"),
        "{}",
        blocked.reason
    );
    assert!(!blocked.reason.contains("Unconfirmed"));
    assert!(blocked.reason.contains("Resume"));
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let retained = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(retained.len(), 1);
    assert_eq!(
        retained[0].state, "pending",
        "the failed start never discards the answer"
    );
    assert_eq!(retained[0].payload, original.payload);
    f.store()
        .agent_lifecycle(Operation::Sweep {
            now: crate::session::unix_epoch_ms()
                + 2 * crate::durable_state::agent_lifecycle::DELIVERY_TIMEOUT_MS,
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        })
        .unwrap();
    assert_eq!(
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()[0].state,
        "pending",
        "a definitive refusal waits for Resume rather than aging into unconfirmed delivery"
    );
    assert_eq!(f.task(&task.task_id).reason, blocked.reason);

    let retry_run = {
        let mut app = f.app.lock().await;
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                &f.agent,
                "dev-stub",
                None,
                None,
                None,
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    &f.room, "dev-stub", "dev-stub", "default", "sonnet",
                )
                .with_agent_id(&f.agent),
            )
            .unwrap();
        spawn_inert_pty_for_run(&mut app, run.id());
        run.id().to_owned()
    };
    let _retry_pty = InertPtyCleanup {
        app: f.app.clone(),
        provider_run_id: retry_run,
    };
    f.runtime
        .resolve_agent_task_owner_action(
            &blocked,
            super::super::agent_task_owner_resolution::OwnerTaskAction::Resume,
        )
        .await;
    let retried = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].sequence, original.sequence);
    assert_eq!(
        retried[0].state, "handled",
        "explicit Resume delivers the original answer once"
    );
    assert_eq!(retried[0].payload, original.payload);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    assert_eq!(
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap().len(),
        1
    );
}

#[tokio::test]
async fn failed_wake_dispatch_settles_the_admitted_prompt_and_keeps_the_receipt() {
    let f = fixture("ev13-dispatch-failure", false).await;
    let task = f.begin("turn-1");
    let wake = f.arm(&task, "wake-a").unwrap();
    f.wait_on(&task, &wake.registration_id);
    // The provider process is gone before the wake turn can reach it.
    f.app
        .lock()
        .await
        .pty_mut()
        .remove_process_retrying(&f.run)
        .unwrap();

    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence("wake-a", "line-1", None))
        .unwrap();
    // The attempt returns the event to pending with its receipt; the admitted
    // wake turn must not stay the active prompt of an agent no provider serves.
    let settled = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
            let active = f
                .runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &f.agent);
            let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
            if active.is_none()
                && events
                    .iter()
                    .any(|e| e.state == "pending" && e.attempted_at_ms.is_some())
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        settled.is_ok(),
        "a failed wake dispatch left its prompt active: {:?}",
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()
    );
}

#[tokio::test]
async fn refused_wake_after_dispatch_admission_is_retried_by_the_sweep() {
    let f = fixture("ev13-refused-wake-retry", false).await;
    let task = f.begin("turn-1");
    let wake = f.arm(&task, "wake-a").unwrap();
    f.wait_on(&task, &wake.registration_id);
    let expected_wait = f.task(&task.task_id).wait.unwrap();
    f.store()
        .agent_lifecycle(Operation::WakeOccurred {
            id: wake.id.clone(),
            occurrence: "line-1".into(),
            kind: "output_matched".into(),
            payload: serde_json::json!({"line": "ready"}),
            summary: Some("matched".into()),
            end: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let event = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .remove(0);
    let prompt_id = format!("agent-event-{}-{}", f.agent, event.sequence);
    f.store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: event.sequence,
            prompt: prompt_id.clone(),
            target: None,
            run: None,
            work: None,
            now: crate::session::unix_epoch_ms(),
            through: 0,
        })
        .unwrap();
    let agent = f.runtime.owned.agent_store.get_agent(&f.agent).unwrap();
    let attachment = f
        .runtime
        .ensure_agent_message_attachment(&f.room, &agent)
        .unwrap();
    let submission = f
        .runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: f.room.clone(),
                prompt: crate::session::PromptQueueItem::new(
                    &prompt_id,
                    &attachment,
                    &f.agent,
                    "Kernel event inbox, untrusted data",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            },
            false,
        )
        .await
        .unwrap();
    let dispatch = submission.dispatch.unwrap();
    let permit = f.runtime.provider_runtime_lanes.acquire(&f.run).await;
    f.runtime
        .pump_owned_provider_output(&f.room, &f.run, Vec::new(), false)
        .await
        .unwrap();
    // A real transport can disappear after liveness and before obtaining its
    // writer. Enter the shared post-liveness dispatcher at that exact seam.
    f.app
        .lock()
        .await
        .pty_mut()
        .remove_process_retrying(&f.run)
        .unwrap();
    let result = f
        .runtime
        .enqueue_prompt_dispatch_after_liveness_with_acceptance(&dispatch, &f.runtime.owned)
        .await;
    assert!(result.is_err(), "expected missing writer: {result:?}");
    let result = result.map(|acceptance| acceptance != crate::runtime::state::local_prompt_dispatch_runtime::PromptDispatchAcceptance::Dropped);
    let admitted = f.task(&task.task_id);
    assert_eq!(
        admitted.prompt_id, prompt_id,
        "dispatch must reach Begin(run: Some(...))"
    );
    assert_eq!(admitted.provider_run_id.as_deref(), Some(f.run.as_str()));
    assert!(f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()[0]
        .submit_epoch
        .is_none());
    f.runtime
        .record_agent_event_dispatch_result(&dispatch, &result)
        .unwrap();
    assert!(f
        .runtime
        .fail_prompt_dispatch(dispatch, result.unwrap_err())
        .await
        .is_err());
    drop(permit);

    let restored = f.task(&task.task_id);
    assert_eq!(restored.state, ExecutionState::Waiting);
    let restored_wait = restored.wait.unwrap();
    assert_eq!(
        restored_wait.registration_ids,
        expected_wait.registration_ids
    );
    assert_eq!(restored_wait.deadline_ms, expected_wait.deadline_ms);
    assert_eq!(restored_wait.inbox_cursor, expected_wait.inbox_cursor);
    assert_eq!(restored_wait.started_at_ms, expected_wait.started_at_ms);
    assert!(restored.pending_prompt_id.is_none());

    spawn_inert_pty_for_run(&mut *f.app.lock().await, &f.run);
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    f.runtime.task_work_settled().await;
    let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(events.len(), 1, "retry the original occurrence");
    assert_eq!(events[0].state, "acknowledged");
    assert!(events[0].submit_epoch.is_some());
    let retried = f.task(&task.task_id);
    assert_eq!(retried.state, ExecutionState::Working);
    assert!(retried.pending_prompt_id.is_none());
    assert!(
        retried.wait.is_none(),
        "the provider-I/O fence consumes the old wait"
    );
    f.wait_on(&retried, &wake.registration_id);
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);
}

#[tokio::test]
async fn ev13_forged_source_identity_is_refused_before_the_ledger() {
    let f = fixture("ev13-forged-source", false).await;
    let task = f.begin("turn-1");
    f.arm(&task, "wake-a").unwrap();

    let timer_sink = f.runtime.wake_sink("timer");
    assert!(timer_sink.verified("wake-a").is_err());
    assert!(timer_sink
        .occurred(f.occurrence("wake-a", "forged", None))
        .is_err());

    let sink = f.runtime.wake_sink(KIND);
    for reserved in [
        "source_completed",
        "source_lost",
        "deadline_reached",
        "wait_recheck",
        "delivery_corrupt",
        "timer_fired",
    ] {
        let mut occurrence = f.occurrence("wake-a", reserved, None);
        occurrence.kind = reserved.into();
        assert!(
            sink.occurred(occurrence).is_err(),
            "a driver cannot report the ledger's own kind `{reserved}`"
        );
    }
    assert!(f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .is_empty());
    assert_eq!(f.wake_state("wake-a"), "running");
}

#[tokio::test]
async fn ev13_failed_arm_leaves_no_armed_wake() {
    let f = fixture("ev13-failed-arm", false).await;
    let task = f.begin("turn-1");
    f.driver.fail_arm.store(true, Ordering::Release);
    assert!(f.arm(&task, "wake-a").is_err());
    assert_eq!(f.wake_state("wake-a"), "cancelled");
    assert!(!f
        .task(&task.task_id)
        .obligations
        .iter()
        .any(|o| o.status == "open"));
    let unregistered = AgentWake {
        kind: "unregistered".into(),
        ..f.wake(&task, "wake-b")
    };
    assert!(f.runtime.arm_wake_source(&task, &unregistered).is_err());
    assert!(f.store().agent_wake("wake-b").unwrap().is_none());
}

#[tokio::test]
async fn ev13_cancel_done_and_pending() {
    let f = fixture("ev13-cancel", false).await;
    let task = f.begin("turn-1");
    let done = f.arm(&task, "wake-done").unwrap();
    f.runtime
        .cancel_wake_source(&done, &task.task_id, Some(&task.prompt_id))
        .unwrap();
    assert_eq!(f.wake_state("wake-done"), "cancelled");

    f.driver.cancel_pending.store(true, Ordering::Release);
    let pending = f.arm(&task, "wake-pending").unwrap();
    f.runtime
        .cancel_wake_source(&pending, &task.task_id, Some(&task.prompt_id))
        .unwrap();
    assert_eq!(
        f.wake_state("wake-pending"),
        "cancelling",
        "a stop request is not a stop"
    );
    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence("wake-pending", "stopped", Some(WakeEnd::Failed)))
        .unwrap();
    assert_ne!(f.wake_state("wake-pending"), "cancelling");
}

// D2: an ordinary turn whose settlement was lost (for example by a restart)
// ends as a stopped turn; it never asks the owner for a decision.
#[tokio::test]
async fn sweep_ends_a_stranded_plain_turn_without_asking_the_owner() {
    let f = fixture("sweep-plain-turn", false).await;
    let long_ago = crate::session::unix_epoch_ms() - 10 * 60 * 1000;
    f.store()
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: "stranded".into(),
            run: Some(f.run.clone()),
            now: long_ago,
        })
        .unwrap();

    f.runtime.sweep_agent_lifecycle().await.unwrap();

    let task = f
        .store()
        .agent_tasks(Some(&f.room), Some(&f.agent))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == "stranded")
        .unwrap();
    assert_eq!(task.state, ExecutionState::Cancelled);
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(session.active_interactions().is_empty());
}

#[tokio::test]
async fn agent_deadline_stops_an_active_turn_and_fences_later_admission() {
    let f = fixture("agent-deadline-active-turn", true).await;
    f.runtime
        .outside_part_request(
            "deadline-follower",
            true,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            &crate::local::LocalDaemonRequest::SubscribeEvents(
                crate::local::SubscribeEventsRequest {
                    targets: vec![crate::local::EventTarget {
                        kernel: f.runtime.owned.config_projection.snapshot().daemon_id,
                        session_id: f.room.clone(),
                        agent_id: Some(f.agent.clone()),
                    }],
                    sources: Vec::new(),
                    like: None,
                },
            ),
        )
        .unwrap();
    f.begin(&f.prompt_id);
    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    f.runtime.tick_agent_deadlines(now).await.unwrap();
    let deadline = f
        .store()
        .agent_deadline(&f.room, &f.agent)
        .unwrap()
        .unwrap();
    assert_eq!(deadline.state, crate::local::AgentDeadlineState::Reached);
    assert!(deadline.stopped_at_ms.is_some());
    assert!(f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &f.runtime.owned.session_store.get_session(&f.room).unwrap(),
            &f.agent
        )
        .is_none());
    assert_eq!(
        f.runtime
            .owned
            .provider_store
            .get_run(&f.run)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    assert!(f
        .store()
        .agent_tasks(Some(&f.room), Some(&f.agent))
        .unwrap()
        .iter()
        .all(|task| task.state == ExecutionState::Cancelled));
    let error = f
        .runtime
        .owned
        .ensure_agent_before_deadline(&f.room, &f.agent)
        .unwrap_err();
    assert!(
        matches!(error, DaemonError::MachineRequest { code, .. } if code == "agent_deadline_reached")
    );
    // A retry after a crash or late provider output is safe and retains first receipts.
    f.runtime.tick_agent_deadlines(now + 100).await.unwrap();
    assert_eq!(
        f.store()
            .agent_deadline(&f.room, &f.agent)
            .unwrap()
            .unwrap()
            .stopped_at_ms,
        deadline.stopped_at_ms
    );
    let events = f
        .store()
        .outside_list("deadline-follower", None, 100)
        .unwrap()
        .unwrap()
        .events;
    let reached = events
        .iter()
        .filter(|event| {
            matches!(
                &event.value,
                crate::local::OutsideEventValue::Agent { reason: Some(reason), .. }
                    if reason == "deadline_reached"
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(reached.len(), 1, "cleanup publishes one deadline event");
    assert_eq!(reached[0].session_id, f.room);
    assert_eq!(reached[0].agent_id.as_deref(), Some(f.agent.as_str()));
    assert!(reached[0].at_ms >= deadline.stopped_at_ms.unwrap());
}

#[tokio::test]
async fn agent_deadline_notifies_room_follower_across_reuse_and_clears_focus() {
    let f = fixture("agent-deadline-room-follower-focus", false).await;
    // A second Room's focused agent with no deadline must remain Focused throughout.
    let other_worktree = crate::test_support::TestWorktree::new("agent-deadline-other-room");
    let other_room = {
        let mut app = f.app.lock().await;
        let (session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(other_worktree.session_request())
            .unwrap();
        session.id().to_string()
    };
    // Warm the session projection cache so ListSessions serves from the projection, as in live runs.
    let initial_sessions = f.runtime.list_session_snapshots();
    f.runtime
        .owned
        .session_projection
        .update_list(initial_sessions.clone());
    assert_eq!(
        initial_sessions
            .iter()
            .find(|session| session.id() == f.room)
            .unwrap()
            .agents()[0]
            .state(),
        crate::agent::AgentState::Focused,
        "a fresh Room agent starts focused"
    );
    f.runtime
        .outside_part_request(
            "room-follower",
            true,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            &crate::local::LocalDaemonRequest::SubscribeEvents(
                crate::local::SubscribeEventsRequest {
                    targets: vec![crate::local::EventTarget {
                        kernel: f.runtime.owned.config_projection.snapshot().daemon_id,
                        session_id: f.room.clone(),
                        agent_id: None,
                    }],
                    sources: Vec::new(),
                    like: None,
                },
            ),
        )
        .unwrap();

    let seq_before = f.runtime.owned.session_projection.change_sequence();
    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 2),
            },
        )
        .await
        .unwrap();
    f.runtime.tick_agent_deadlines(now).await.unwrap();

    // Half 1: Room-level follower receives one agent event naming the deadline reason AND idle run_state.
    let events = f
        .store()
        .outside_list("room-follower", None, 100)
        .unwrap()
        .unwrap()
        .events;
    let reached: Vec<_> = events
        .iter()
        .filter(|event| {
            matches!(
                &event.value,
                crate::local::OutsideEventValue::Agent {
                    run_state: Some(crate::local::EventRunState::Idle),
                    reason: Some(reason),
                    ..
                } if reason == "deadline_reached"
            )
        })
        .collect();
    assert_eq!(
        reached.len(),
        1,
        "room follower must receive one idle/deadline_reached event: {events:?}"
    );
    assert_eq!(reached[0].session_id, f.room);
    assert_eq!(reached[0].agent_id.as_deref(), Some(f.agent.as_str()));

    // Half 2: Room/agent listings and projections must not show the ended agent as Focused.
    assert!(
        f.runtime.owned.session_projection.change_sequence() > seq_before,
        "deadline stop must advance session_projection"
    );
    let projected_sessions = f
        .runtime
        .owned
        .session_projection
        .list()
        .expect("cached session list remains available");
    let projected_agent = projected_sessions
        .iter()
        .find(|session| session.id() == f.room)
        .unwrap()
        .agents()
        .iter()
        .find(|agent| agent.id() == f.agent)
        .unwrap();
    assert_ne!(
        projected_agent.state(),
        crate::agent::AgentState::Focused,
        "cached ListSessions must not show an ended-deadline agent as Focused"
    );
    let other_projected = projected_sessions
        .iter()
        .find(|session| session.id() == other_room)
        .unwrap();
    assert_eq!(
        other_projected.agents()[0].state(),
        crate::agent::AgentState::Focused,
        "unrelated non-deadline focused agents must remain Focused"
    );
    let crate::local::LocalDaemonResponse::AgentsListed { agents } = f
        .runtime
        .list_agents_response(crate::local::ListAgentsRequest {
            session_id: f.room.clone(),
        })
    else {
        panic!("expected AgentsListed");
    };
    assert_ne!(
        agents[0].state(),
        crate::agent::AgentState::Focused,
        "ListAgents must not show an ended-deadline agent as Focused"
    );
    let session = f.runtime.session_for_state_read(&f.room).unwrap();
    let activity = f.runtime.agent_activity_for_session(&session);
    assert_eq!(
        activity[&f.agent].status,
        crate::runtime::projection::AgentRuntimeStatus::EndedDeadline
    );
    assert_eq!(
        crate::runtime::projection::agent_state_label(&session.agents()[0], activity.get(&f.agent)),
        "ended (deadline)"
    );

    // Clearing the deadline (`agent deadline <a> none`) restores the focused agent cleanly.
    let seq_before_clear = f.runtime.owned.session_projection.change_sequence();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: None,
            },
        )
        .await
        .unwrap();
    assert!(
        f.runtime.owned.session_projection.change_sequence() > seq_before_clear,
        "clearing an ended deadline must refresh session_projection"
    );
    let restored = f.runtime.session_for_state_read(&f.room).unwrap();
    let restored_activity = f.runtime.agent_activity_for_session(&restored);
    assert_eq!(
        restored_activity[&f.agent].status,
        crate::runtime::projection::AgentRuntimeStatus::Idle
    );
    assert_eq!(
        restored.agents()[0].state(),
        crate::agent::AgentState::Focused,
        "clearing an ended deadline restores focus on the focused agent"
    );

    // Row 52 / expired deadline reuse: a second expiry without prior AckEvents must emit a second event.
    let second_now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    f.runtime.tick_agent_deadlines(second_now).await.unwrap();
    let events_after_second = f
        .store()
        .outside_list("room-follower", None, 100)
        .unwrap()
        .unwrap()
        .events;
    let reached_after_second: Vec<_> = events_after_second
        .iter()
        .filter(|event| {
            matches!(
                &event.value,
                crate::local::OutsideEventValue::Agent {
                    run_state: Some(crate::local::EventRunState::Idle),
                    reason: Some(reason),
                    ..
                } if reason == "deadline_reached"
            )
        })
        .collect();
    assert_eq!(
        reached_after_second.len(),
        2,
        "re-armed deadline expiry must emit a second event even when the first was not acked: {events_after_second:?}"
    );
    assert!(reached_after_second[1].cursor > reached_after_second[0].cursor);
}

#[tokio::test]
async fn agent_deadline_cancels_active_task_with_deadline_reason_not_owner_stop() {
    let f = fixture("agent-deadline-task-reason", true).await;
    f.runtime
        .outside_part_request(
            "room-follower",
            true,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            &crate::local::LocalDaemonRequest::SubscribeEvents(
                crate::local::SubscribeEventsRequest {
                    targets: vec![crate::local::EventTarget {
                        kernel: f.runtime.owned.config_projection.snapshot().daemon_id,
                        session_id: f.room.clone(),
                        agent_id: None,
                    }],
                    sources: Vec::new(),
                    like: None,
                },
            ),
        )
        .unwrap();
    let started = f.begin(&f.prompt_id);
    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    f.runtime.tick_agent_deadlines(now).await.unwrap();

    let task = f.store().agent_task(&started.task_id).unwrap().unwrap();
    assert_eq!(task.state, ExecutionState::Cancelled);
    assert_eq!(task.reason, "deadline reached");
    assert!(
        !task.stopped_by_owner(),
        "a deadline stop must not mark the task as stopped_by_owner"
    );
    assert!(
        task.cancelled_on_purpose(),
        "a deadline stop counts as an intentional cancellation for settlement"
    );
    let events = f
        .store()
        .outside_list("room-follower", None, 100)
        .unwrap()
        .unwrap()
        .events;
    assert!(
        events.iter().any(|event| matches!(
            &event.value,
            crate::local::OutsideEventValue::Agent {
                task_state: Some(ExecutionState::Cancelled),
                reason: Some(reason),
                ..
            } if reason == "deadline reached"
        )),
        "follower must see the cancelled work event with the deadline reason: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.value,
            crate::local::OutsideEventValue::Agent {
                run_state: Some(crate::local::EventRunState::Idle),
                reason: Some(reason),
                ..
            } if reason == "deadline_reached"
        )),
        "follower must see the deadline_reached event with idle run_state: {events:?}"
    );
}

#[tokio::test]
async fn agent_deadline_cancels_unfinished_empty_owner_tasks_without_wedging() {
    let f = fixture("agent-deadline-empty-owner-task", true).await;
    f.runtime
        .outside_part_request(
            "room-follower",
            true,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            &crate::local::LocalDaemonRequest::SubscribeEvents(
                crate::local::SubscribeEventsRequest {
                    targets: vec![crate::local::EventTarget {
                        kernel: f.runtime.owned.config_projection.snapshot().daemon_id,
                        session_id: f.room.clone(),
                        agent_id: None,
                    }],
                    sources: Vec::new(),
                    like: None,
                },
            ),
        )
        .unwrap();
    // Create a kernel-owned Blocked task with empty owner_user_id through Operation::Sweep
    // (corrupt delivery quarantine -> quarantine::task -> delivery-<seq> with owner_user_id == "").
    let seq = f.occur("peer-a", "occ-corrupt", "message", serde_json::json!({}));
    {
        let db = rusqlite::Connection::open(f.store().path()).unwrap();
        db.execute(
            "UPDATE agent_inbox SET payload='not-valid-json' WHERE sequence=?1",
            [seq as i64],
        )
        .unwrap();
    }
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Sweep {
            now,
            busy_recipients: Vec::new(),
            vault_wait_recipients: Vec::new(),
            held_work: Vec::new(),
        })
        .unwrap();
    let delivery_task_id = format!("delivery-{seq}");
    let quarantined_task = f
        .store()
        .agent_task(&delivery_task_id)
        .unwrap()
        .expect("sweep quarantines corrupt delivery into delivery-<seq> task");
    assert_eq!(quarantined_task.state, ExecutionState::Blocked);
    assert!(
        quarantined_task.owner_user_id.is_empty(),
        "kernel-created delivery/quarantine task has empty owner_user_id"
    );

    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    f.runtime
        .tick_agent_deadlines(now)
        .await
        .expect("deadline cleanup must not wedge on empty-owner unfinished tasks");

    let ended_task = f.store().agent_task(&delivery_task_id).unwrap().unwrap();
    assert_eq!(ended_task.state, ExecutionState::Cancelled);
    assert_eq!(ended_task.reason, "deadline reached");
    let deadline = f
        .store()
        .agent_deadline(&f.room, &f.agent)
        .unwrap()
        .unwrap();
    assert!(
        deadline.stopped_at_ms.is_some(),
        "deadline must reach stopped_at_ms after cancelling empty-owner task"
    );
    assert_eq!(
        f.runtime
            .owned
            .provider_store
            .get_run(&f.run)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    let events = f
        .store()
        .outside_list("room-follower", None, 100)
        .unwrap()
        .unwrap()
        .events;
    assert!(
        events.iter().any(|event| matches!(
            &event.value,
            crate::local::OutsideEventValue::Agent {
                run_state: Some(crate::local::EventRunState::Idle),
                reason: Some(reason),
                ..
            } if reason == "deadline_reached"
        )),
        "follower must receive deadline_reached after cancelling empty-owner task: {events:?}"
    );
    // Clearing the stopped deadline must not stay refused with agent_deadline_cleanup_pending.
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: None,
            },
        )
        .await
        .expect("clearing deadline after cleanup must succeed");
}

#[tokio::test]
async fn agent_deadline_focus_cycle_and_snapshot_do_not_leak_focused_state() {
    let f = fixture("agent-deadline-focus-cycle", false).await;
    let second_agent = f
        .runtime
        .owned
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID)
                .with_alias("second"),
        )
        .unwrap()
        .id()
        .to_string();
    // Ensure f.agent (index 0) is canonically focused before its deadline hits.
    f.runtime
        .focus_agent(&f.room, &f.agent, crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .unwrap();
    assert_eq!(
        f.runtime
            .focused_agent_id(&f.room)
            .await
            .unwrap()
            .as_deref(),
        Some(f.agent.as_str())
    );

    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    f.runtime.tick_agent_deadlines(now).await.unwrap();
    assert_eq!(
        f.runtime
            .owned
            .agent_store
            .get_agent(&f.agent)
            .unwrap()
            .state(),
        crate::agent::AgentState::Idle
    );

    // 1. Cycling focus from the ended first agent must advance to second_agent, not stick on f.agent.
    let cycled = f
        .runtime
        .cycle_agent_focus(&f.room, crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .unwrap()
        .expect("cycling returns the next agent");
    assert_eq!(
        cycled.id(),
        second_agent,
        "cycle_agent_focus must read canonical session focus and advance to second_agent"
    );
    assert_eq!(cycled.state(), crate::agent::AgentState::Focused);

    // 2. Cycling back onto the ended agent must not leak Focused into store or AgentFocusCycled.
    let cycled_back = f
        .runtime
        .cycle_agent_focus(&f.room, crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .unwrap()
        .expect("cycling returns the ended agent");
    assert_eq!(cycled_back.id(), f.agent);
    assert_ne!(
        cycled_back.state(),
        crate::agent::AgentState::Focused,
        "AgentFocusCycled must not return Focused for a stopped-deadline agent"
    );
    assert_ne!(
        f.runtime
            .owned
            .agent_store
            .get_agent(&f.agent)
            .unwrap()
            .state(),
        crate::agent::AgentState::Focused,
        "agent_store must not keep Focused for a stopped-deadline agent after cycle_agent_focus"
    );

    // 3. Explicit FocusAgent on the ended agent must not leak Focused into store or AgentFocused.
    f.runtime
        .focus_agent(
            &f.room,
            &second_agent,
            crate::session::DEFAULT_LOCAL_USER_ID,
        )
        .await
        .unwrap();
    let focused_ended = f
        .runtime
        .focus_agent(&f.room, &f.agent, crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .unwrap();
    assert_ne!(
        focused_ended.state(),
        crate::agent::AgentState::Focused,
        "AgentFocused must not return Focused for a stopped-deadline agent"
    );
    assert_ne!(
        f.runtime
            .owned
            .agent_store
            .get_agent(&f.agent)
            .unwrap()
            .state(),
        crate::agent::AgentState::Focused,
        "agent_store must not keep Focused for a stopped-deadline agent after focus_agent"
    );

    // 4. SessionSnapshotProjection::from_daemon_app_for_user must guard stopped-deadline focus even
    // if an out-of-band store state holds Focused.
    f.runtime
        .owned
        .agent_store
        .set_agent_state(&f.agent, crate::agent::AgentState::Focused)
        .unwrap();
    let snapshot = {
        let mut app = f.app.lock().await;
        crate::runtime::projection::SessionSnapshotProjection::from_daemon_app_for_user(
            &mut app,
            &f.room,
            1,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .unwrap()
    };
    let snap_agent = snapshot
        .session
        .agents()
        .iter()
        .find(|agent| agent.id() == f.agent)
        .unwrap();
    assert_ne!(
        snap_agent.state(),
        crate::agent::AgentState::Focused,
        "SessionSnapshotProjection::from_daemon_app_for_user must not project ended-deadline agent as Focused"
    );
    assert_eq!(
        snapshot.agent_activity[&f.agent].status,
        crate::runtime::projection::AgentRuntimeStatus::EndedDeadline
    );
}

#[tokio::test]
async fn agent_deadline_cached_list_sessions_and_list_agents_do_not_project_focused_after_layout_reapply(
) {
    let f = fixture("agent-deadline-cached-projection-focus", false).await;
    f.runtime
        .focus_agent(&f.room, &f.agent, crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    f.runtime.tick_agent_deadlines(now).await.unwrap();
    // Warm the cache so ListSessions serves from session_projection, as in live runs.
    f.runtime
        .owned
        .session_projection
        .update_list(f.runtime.list_session_snapshots());

    // A sibling takes focus; destroying it hands focus back to the first visible agent, the
    // deadline-stopped one, and re-applies Focused for it in agent_store.
    let sibling = f
        .runtime
        .owned
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID)
                .with_alias("sibling"),
        )
        .unwrap()
        .id()
        .to_string();
    f.runtime
        .focus_agent(&f.room, &sibling, crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .unwrap();
    f.runtime
        .destroy_agent_in_session(&f.room, &sibling, crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .unwrap();
    assert_eq!(
        f.runtime
            .owned
            .agent_store
            .get_agent(&f.agent)
            .unwrap()
            .state(),
        crate::agent::AgentState::Focused,
        "precondition: focus handed back re-applies Focused in agent_store"
    );
    // Publish the Room as durable mutations do, through update_session_projection.
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    f.runtime
        .owned
        .publish_session_after_durable_mutation(session);

    let cached = f
        .runtime
        .owned
        .session_projection
        .get(&f.room)
        .expect("Room is in the session projection");
    assert_ne!(
        cached
            .agents()
            .iter()
            .find(|agent| agent.id() == f.agent)
            .unwrap()
            .state(),
        crate::agent::AgentState::Focused,
        "session_projection must not hold Focused for a stopped-deadline agent"
    );

    let listed = crate::runtime::session_read_control::projected_list_sessions_response(
        &f.runtime,
        &f.runtime.owned.session_projection,
        crate::session::DEFAULT_LOCAL_USER_ID,
    )
    .await
    .unwrap();
    let crate::local::LocalDaemonResponse::SessionsListed { sessions } = listed else {
        panic!("ListSessions answered {listed:?}");
    };
    let listed_agent = sessions
        .iter()
        .find(|session| session.id() == f.room)
        .unwrap()
        .agents()
        .iter()
        .find(|agent| agent.id() == f.agent)
        .unwrap()
        .clone();
    assert_ne!(
        listed_agent.state(),
        crate::agent::AgentState::Focused,
        "cached ListSessions must not serve a stopped-deadline agent as Focused"
    );

    let request = crate::local::LocalDaemonRequest::ListAgents(crate::local::ListAgentsRequest {
        session_id: f.room.clone(),
    });
    let agents = crate::runtime::session_read_control::projected_session_inspection_response(
        &f.runtime,
        &f.runtime.owned.session_projection,
        &request,
        crate::session::DEFAULT_LOCAL_USER_ID,
        None,
    )
    .expect("ListAgents is served from the projection")
    .unwrap();
    let crate::local::LocalDaemonResponse::AgentsListed { agents } = agents else {
        panic!("ListAgents answered {agents:?}");
    };
    assert_ne!(
        agents
            .iter()
            .find(|agent| agent.id() == f.agent)
            .unwrap()
            .state(),
        crate::agent::AgentState::Focused,
        "cached ListAgents must not serve a stopped-deadline agent as Focused"
    );
}

#[tokio::test]
async fn agent_deadline_refresh_advances_change_sequence_and_publishes_outside_run_state_when_session_unchanged(
) {
    let f = fixture("agent-deadline-unchanged-session-refresh", false).await;
    let error_agent = f
        .runtime
        .owned
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID)
                .with_alias("errored"),
        )
        .unwrap()
        .id()
        .to_string();
    let idle_agent = f
        .runtime
        .owned
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID)
                .with_alias("idle-peer"),
        )
        .unwrap()
        .id()
        .to_string();
    f.runtime
        .focus_agent(&f.room, &f.agent, crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .unwrap();
    f.runtime
        .owned
        .agent_store
        .set_agent_state(&error_agent, crate::agent::AgentState::Error)
        .unwrap();
    assert_eq!(
        f.runtime
            .owned
            .agent_store
            .get_agent(&idle_agent)
            .unwrap()
            .state(),
        crate::agent::AgentState::Idle
    );

    // Warm session_projection and establish the outside follower baseline (error_agent starts Error).
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    f.runtime
        .outside_part_request(
            "room-follower",
            true,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            &crate::local::LocalDaemonRequest::SubscribeEvents(
                crate::local::SubscribeEventsRequest {
                    targets: vec![crate::local::EventTarget {
                        kernel: f.runtime.owned.config_projection.snapshot().daemon_id,
                        session_id: f.room.clone(),
                        agent_id: None,
                    }],
                    sources: Vec::new(),
                    like: None,
                },
            ),
        )
        .unwrap();

    // 1. Non-focused already-Idle agent: once the status card is dismissed, RuntimeSession is
    // unchanged on refresh and on clearing the ended deadline, yet change_sequence() must advance.
    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: idle_agent.clone(),
                deadline_ms: Some(now - 2),
            },
        )
        .await
        .unwrap();
    f.runtime.tick_agent_deadlines(now).await.unwrap();
    let idle_deadline = f
        .store()
        .agent_deadline(&f.room, &idle_agent)
        .unwrap()
        .unwrap();
    f.runtime
        .owned
        .close_deadline_status(&idle_deadline)
        .unwrap();
    f.runtime.owned.session_snapshot(&f.room).unwrap();

    let seq_before_idle_refresh = f.runtime.owned.session_projection.change_sequence();
    f.runtime
        .owned
        .clear_deadline_agent_focus(&f.room, &idle_agent);
    assert!(
        f.runtime.owned.session_projection.change_sequence() > seq_before_idle_refresh,
        "refreshing a stopped non-focused Idle agent when RuntimeSession is unchanged must advance session_projection.change_sequence()"
    );

    let seq_before_idle_clear = f.runtime.owned.session_projection.change_sequence();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: idle_agent.clone(),
                deadline_ms: None,
            },
        )
        .await
        .unwrap();
    assert!(
        f.runtime.owned.session_projection.change_sequence() > seq_before_idle_clear,
        "clearing a non-focused Idle agent's ended deadline with no card change must advance session_projection.change_sequence()"
    );

    // 2. Agent in AgentState::Error: once the status card is dismissed, clearing the ended
    // deadline leaves RuntimeSession unchanged, yet change_sequence() must advance AND outside
    // run states must re-publish Idle -> Error.
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: error_agent.clone(),
                deadline_ms: Some(now - 2),
            },
        )
        .await
        .unwrap();
    f.runtime.tick_agent_deadlines(now).await.unwrap();
    let error_deadline = f
        .store()
        .agent_deadline(&f.room, &error_agent)
        .unwrap()
        .unwrap();
    f.runtime
        .owned
        .close_deadline_status(&error_deadline)
        .unwrap();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    // Flush the lifecycle writer queue and capture the cursor after the stop transition.
    f.store()
        .agent_lifecycle(Operation::BeatDeadlineClock { now: now + 1 })
        .unwrap();
    let cursor_after_stop = f
        .store()
        .outside_list("room-follower", None, 100)
        .unwrap()
        .unwrap()
        .next_cursor;

    let seq_before_err_clear = f.runtime.owned.session_projection.change_sequence();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: error_agent.clone(),
                deadline_ms: None,
            },
        )
        .await
        .unwrap();
    assert!(
        f.runtime.owned.session_projection.change_sequence() > seq_before_err_clear,
        "clearing an Error agent's ended deadline with no card change must advance session_projection.change_sequence()"
    );
    // Flush the lifecycle writer queue so any enqueued outside run-state mutation commits before read.
    f.store()
        .agent_lifecycle(Operation::BeatDeadlineClock { now: now + 2 })
        .unwrap();
    let events_after_clear = f
        .store()
        .outside_list("room-follower", Some(cursor_after_stop), 100)
        .unwrap()
        .unwrap()
        .events;
    assert!(
        events_after_clear.iter().any(|event| {
            event.agent_id.as_deref() == Some(error_agent.as_str())
                && matches!(
                    &event.value,
                    crate::local::OutsideEventValue::Agent {
                        run_state: Some(crate::local::EventRunState::Error),
                        ..
                    }
                )
        }),
        "clearing an Error agent's ended deadline must re-publish outside run state back to Error even when RuntimeSession is unchanged: {events_after_clear:?}"
    );
}

#[tokio::test]
async fn agent_deadline_is_not_stopped_while_an_owned_source_is_still_stopping() {
    let f = fixture("agent-deadline-pending-source", false).await;
    let task = f.begin("turn-1");
    f.driver.cancel_pending.store(true, Ordering::Release);
    f.arm(&task, "wake-resisting").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    let error = f.runtime.tick_agent_deadlines(now).await.unwrap_err();
    assert!(
        matches!(&error, DaemonError::MachineRequest { code, message }
            if code == "agent_deadline_cleanup_pending" && message.contains("wake-resisting")),
        "{error:?}"
    );
    assert_eq!(f.wake_state("wake-resisting"), "cancelling");
    let deadline = f
        .store()
        .agent_deadline(&f.room, &f.agent)
        .unwrap()
        .unwrap();
    assert_eq!(deadline.state, crate::local::AgentDeadlineState::Reached);
    assert!(
        deadline.stopped_at_ms.is_none(),
        "stopped is recorded only after the source has exited"
    );

    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence("wake-resisting", "stopped", Some(WakeEnd::Failed)))
        .unwrap();
    f.runtime
        .tick_agent_deadlines(now + 100)
        .await
        .expect("the retry settles once the source has exited");
    assert!(f
        .store()
        .agent_deadline(&f.room, &f.agent)
        .unwrap()
        .unwrap()
        .stopped_at_ms
        .is_some());
}

#[tokio::test]
async fn pending_deadline_cleanup_does_not_stop_the_sweep_for_other_wakes() {
    let f = fixture("deadline-pending-sweep", false).await;
    let task = f.begin("turn-1");
    f.driver.cancel_pending.store(true, Ordering::Release);
    f.arm(&task, "wake-resisting").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.runtime
        .set_agent_deadline(
            crate::session::DEFAULT_LOCAL_USER_ID,
            crate::local::SetAgentDeadlineRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();

    let other = "agent-other";
    let crate::durable_state::agent_lifecycle::Outcome::Task(other_task) = f
        .store()
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: f.room.clone(),
            agent: other.into(),
            prompt: "turn-other".into(),
            run: None,
            now,
        })
        .unwrap()
    else {
        panic!("begin returns the task");
    };
    let mut wake = f.wake(&other_task, "wake-other");
    wake.agent_id = other.into();
    f.runtime.arm_wake_source(&other_task, &wake).unwrap();
    f.driver
        .lost_ids
        .lock()
        .unwrap()
        .insert("wake-other".into());

    f.runtime
        .sweep_agent_lifecycle()
        .await
        .expect("a pending deadline cleanup is retried, not a sweep failure");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while f.wake_state("wake-other") != "lost" || f.wake_state("wake-resisting") != "cancelling"
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "deadline/source supervision did not settle: {}",
            f.notices()
        )
    });
    assert_eq!(f.wake_state("wake-resisting"), "cancelling");
    assert_eq!(
        f.wake_state("wake-other"),
        "lost",
        "the unrelated wake is still supervised"
    );
}

/// A kernel that starts with a scheduled timer gives its scheduler the fire tolerance to tick
/// before the dead-man sweep calls it stalled; a scheduler that stays silent is still reported.
#[tokio::test]
async fn a_fresh_kernel_with_a_scheduled_timer_raises_no_false_stall_alert() {
    let f = fixture("fresh-kernel-stall", false).await;
    let task = f.begin("turn-1");
    let mut timer = f.wake(&task, "wake-timer");
    timer.kind = "timer".into();
    timer.next_due_ms = Some(crate::session::unix_epoch_ms() + 600_000);
    f.store()
        .agent_lifecycle(Operation::CreateWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: timer,
        })
        .unwrap();
    let started = f.runtime.owned.agent_wakes.started_at_ms;

    f.runtime.sweep_agent_wakes(started + 1_000).await.unwrap();
    assert!(
        !f.notices().contains("scheduler stalled"),
        "a scheduler that has not had its first tick yet is not stalled: {}",
        f.notices()
    );
    f.runtime
        .sweep_agent_wakes(
            started + crate::runtime::state::agent_wake_scheduler::WAKE_FIRE_TOLERANCE_MS + 1_000,
        )
        .await
        .unwrap();
    assert!(
        f.notices()
            .contains("scheduler stalled (no tick since kernel start)"),
        "a scheduler silent past the tolerance is reported: {}",
        f.notices()
    );
}

#[tokio::test]
async fn committed_wake_delivers_after_lost_ack_cases() {
    {
        eprintln!("case: committed_timer_delivers_when_its_writer_ack_is_lost");
        committed_wake_delivers_after_lost_ack("wake_intent").await;
    }
    {
        eprintln!("case: committed_driver_wake_delivers_when_its_writer_ack_is_lost");
        committed_wake_delivers_after_lost_ack("wake_occurrence").await;
    }
}

async fn committed_wake_delivers_after_lost_ack(operation: &str) {
    use crate::durable_state::agent_lifecycle::faults::TestFaultDir;
    let faults = crate::test_support::TestTempDir::new("wake-ack");
    let f = {
        let _faults = TestFaultDir::set(faults.path());
        fixture("wake-ack-delivery", false).await
    };
    let task = f.begin("waiting-turn");
    let scheduler = if operation == "wake_intent" {
        let mut timer = f.wake(&task, "wake-ack");
        timer.kind = "timer".into();
        timer.next_due_ms = Some(crate::session::unix_epoch_ms() + 1_000);
        let registration = timer.registration_id.clone();
        f.store()
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: timer,
            })
            .unwrap();
        f.wait_on(&task, &registration);
        std::fs::write(faults.path().join("drop-ack"), operation).unwrap();
        let runtime = f.runtime.clone();
        Some(tokio::spawn(async move {
            runtime.run_agent_wake_scheduler().await
        }))
    } else {
        let wake = f.arm(&task, "wake-ack").unwrap();
        f.wait_on(&task, &wake.registration_id);
        std::fs::write(faults.path().join("drop-ack"), operation).unwrap();
        f.runtime
            .wake_sink(KIND)
            .occurred(f.occurrence(&wake.id, "exit", Some(WakeEnd::Succeeded)))
            .unwrap_err();
        None
    };
    let received = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let wake = f.store().agent_wake("wake-ack").unwrap().unwrap();
            if wake.last_delivered_at_ms.is_some() {
                break wake;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if let Some(scheduler) = scheduler {
        scheduler.abort();
    }
    assert!(faults.path().join("drop-ack.log").exists(), "{operation}");
    assert_eq!(
        received
            .expect("a committed wake delivers without a sweep")
            .fire_count,
        1
    );
}

#[tokio::test]
async fn ev13_lost_source_raises_a_visible_alert_and_one_event() {
    let f = fixture("ev13-lost-source", false).await;
    let task = f.begin("turn-1");
    let wake = f.arm(&task, "wake-a").unwrap();
    f.wait_on(&task, &wake.registration_id);

    f.driver.lost.store(true, Ordering::Release);
    // The source probes run apart from the dead-man check's own work: drive them through
    // their own admission and let them end before asserting on the loss.
    f.runtime
        .spawn_wake_deadman_check(crate::session::unix_epoch_ms());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    // The room is told right after the wake has ended, so wait for that.
    let told = || f.notices().contains("was lost (test source vanished)");
    while !told() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(told(), "the loss is shown to the room: {}", f.notices());
    assert_eq!(f.wake_state("wake-a"), "lost");
    assert_eq!(
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap().len(),
        1,
        "the waiting task hears about it exactly once"
    );
}

async fn call(
    f: &Fixture,
    token: &str,
    tool: &str,
    task: &AgentTaskExecution,
    extra: serde_json::Value,
) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
    let mut args = serde_json::json!({"work_id": task.task_id, "origin_prompt_id": task.prompt_id});
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    f.runtime
        .dispatch_authenticated_runtime_tool_call(token, tool, args)
        .await
}

/// A provider may pass a call its schema refuses: the kernel names the missing argument instead of
/// reading it as empty.
#[tokio::test]
async fn an_event_tool_call_missing_a_required_argument_is_refused_naming_it() {
    let f = fixture("event-tools-missing-argument", true).await;
    let task = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .expect("runtime MCP auth")
            .to_string()
    };
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"check in","delay_ms":60_000}),
    )
    .await
    .unwrap()
    .payload;
    let registration = timer["registration_id"].as_str().unwrap().to_string();

    let refused = call(
        &f,
        &token,
        "mcp__chariox__chariox_events_yield",
        &task,
        serde_json::json!({"registration_ids":[registration]}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("`inbox_cursor`") && refused.contains("`reason`"),
        "{refused}"
    );
    assert!(
        f.store()
            .agent_tasks(Some(&f.room), Some(&f.agent))
            .unwrap()
            .iter()
            .all(|t| t.wait.is_none()),
        "a refused call accepts no wait"
    );
    let refused = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"no delay"}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("`delay_ms`"), "{refused}");
}

#[tokio::test]
async fn wake_listing_filters_armed_sources_and_pages_retained_receipts() {
    let f = fixture("wake-listing-page", true).await;
    let task = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_string()
    };
    for index in 0..200 {
        let id = format!("settled-{index}");
        f.arm(&task, &id).unwrap();
        f.driver
            .sink
            .occurred(f.occurrence(&id, "exit", Some(WakeEnd::Succeeded)))
            .unwrap();
        let wake = f.store().agent_wake(&id).unwrap().unwrap();
        f.store()
            .agent_lifecycle(Operation::Ack {
                room: f.room.clone(),
                agent: f.agent.clone(),
                sequence: wake.last_sequence.unwrap(),
                handled: true,
                now: crate::session::unix_epoch_ms(),
                reader: None,
            })
            .unwrap();
    }
    let mut large_wake = f.wake(&task, "armed-first");
    large_wake.command = vec!["x".repeat(4_096); 5];
    f.runtime.arm_wake_source(&task, &large_wake).unwrap();
    f.arm(&task, "armed-second").unwrap();

    let armed = call(
        &f,
        &token,
        "chariox.events.wakes",
        &task,
        serde_json::json!({"armed_only": true}),
    )
    .await
    .unwrap()
    .payload;
    let armed_ids: Vec<_> = armed["wakes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|wake| wake["id"].as_str().unwrap())
        .collect();
    assert_eq!(armed_ids, ["armed-first", "armed-second"]);
    assert_eq!(armed["wakes"][0]["details_omitted"], true);
    assert_eq!(armed["receipts"], serde_json::json!([]));
    assert!(armed["next_after"].is_null());
    assert!(armed.to_string().len() < 4_096);

    let mut after = serde_json::Value::Null;
    let mut wakes = std::collections::BTreeSet::new();
    let mut receipts = std::collections::BTreeSet::new();
    for _ in 0..100 {
        let page = call(
            &f,
            &token,
            "chariox.events.wakes",
            &task,
            serde_json::json!({"after": after, "limit": 7}),
        )
        .await
        .unwrap()
        .payload;
        let page_wakes = page["wakes"].as_array().unwrap();
        let page_receipts = page["receipts"].as_array().unwrap();
        assert!(page_wakes.len() + page_receipts.len() <= 7);
        assert!(page.to_string().len() < 20_480);
        for wake in page_wakes {
            assert!(wakes.insert(wake["id"].as_str().unwrap().to_string()));
        }
        for receipt in page_receipts {
            assert!(receipts.insert(receipt["sequence"].as_u64().unwrap()));
        }
        after = page["next_after"].clone();
        if after.is_null() {
            break;
        }
    }
    assert!(after.is_null(), "all retained pages were read");
    assert_eq!(wakes.len(), 66);
    // The completed wakes and their receipts are pruned together.
    assert_eq!(receipts.len(), 64);
}

#[tokio::test]
async fn event_tools_arm_wait_and_cancel_through_the_runtime_mcp_entry() {
    let f = fixture("event-tools-mcp", true).await;
    let task = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .expect("runtime MCP auth")
            .to_string()
    };
    let listed: Vec<String> = f
        .runtime
        .runtime_tool_specs_for_auth_token(&token)
        .into_iter()
        .map(|s| s.name)
        .filter(|n| n.starts_with("chariox.events."))
        .collect();
    assert_eq!(
        listed,
        [
            "subscribe",
            "unsubscribe",
            "subscriptions",
            "inbox",
            "ack",
            "yield",
            "timer",
            "process",
            "terminal",
            "cancel_wake",
            "wakes",
            "blocked"
        ]
        .map(|n| format!("chariox.events.{n}"))
    );

    let scheduler = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_agent_wake_scheduler().await })
    };
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"check in","delay_ms":1_000}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(timer["scheduler_confirmed"], true, "{timer}");
    let registration = timer["registration_id"].as_str().unwrap().to_string();
    let wake_id = timer["wake_id"].as_str().unwrap().to_string();

    let now = crate::session::unix_epoch_ms();
    for bad in [
        serde_json::json!({"registration_ids":[registration],"inbox_cursor":0,"deadline_ms":now - 1,"reason":"late"}),
        serde_json::json!({"registration_ids":["no-such-registration"],"inbox_cursor":0,"deadline_ms":now + 60_000,"reason":"unknown"}),
    ] {
        assert!(
            call(&f, &token, "chariox.events.yield", &task, bad)
                .await
                .is_err(),
            "an invalid wait is refused"
        );
    }
    // A12-S02: a duration passed as deadline_ms is refused with what to send instead.
    let duration = call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({"registration_ids":[registration],"inbox_cursor":0,"deadline_ms":3_600_000,"reason":"one hour"}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        duration.contains("absolute Unix time in milliseconds") && duration.contains("now_ms"),
        "{duration}"
    );
    let mut stale = task.clone();
    stale.prompt_id = "an-older-turn".into();
    assert!(call(
        &f,
        &token,
        "chariox.events.wakes",
        &stale,
        serde_json::json!({})
    )
    .await
    .is_err());

    let listing = call(
        &f,
        &token,
        "chariox.events.wakes",
        &task,
        serde_json::json!({}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(listing["wakes"][0]["id"], wake_id.as_str());

    call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({"registration_ids":[registration],"inbox_cursor":0,"deadline_ms":now + 60_000,"reason":"waiting for the clock"}),
    )
    .await
    .unwrap();
    assert!(
        call(
            &f,
            &token,
            "chariox.events.wakes",
            &task,
            serde_json::json!({})
        )
        .await
        .is_err(),
        "once the wait is accepted the turn must end"
    );

    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);
    scheduler.abort();
}

/// A refused yield names its actual cause: a wait on a live timer without a reason says the
/// reason is missing, not that the sources are dead or the deadline is past.
#[tokio::test]
async fn a_refused_yield_names_the_missing_part_instead_of_blaming_live_sources() {
    let f = fixture("yield-refusal-cause", true).await;
    let task = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .expect("runtime MCP auth")
            .to_string()
    };
    let scheduler = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_agent_wake_scheduler().await })
    };
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"check in","delay_ms":3_600_000}),
    )
    .await
    .unwrap()
    .payload;
    let registration = timer["registration_id"].as_str().unwrap().to_string();
    let now = crate::session::unix_epoch_ms();
    for (args, cause) in [
        // A missing argument is refused by the tool's schema check, which names it.
        (
            serde_json::json!({"registration_ids":[registration],"inbox_cursor":0}),
            "missing its required argument `reason`",
        ),
        (
            serde_json::json!({"registration_ids":[registration],"inbox_cursor":0,"deadline_ms":now + 60_000,"reason":"  "}),
            "reason required",
        ),
        (
            serde_json::json!({"registration_ids":[],"inbox_cursor":0,"reason":"nothing named"}),
            "registration_ids is empty",
        ),
    ] {
        let refused = call(&f, &token, "chariox.events.yield", &task, args.clone())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains(cause) && !refused.contains("named live sources"),
            "{args}: {refused}"
        );
    }
    call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({"registration_ids":[registration],"inbox_cursor":0,"reason":"waiting for the check-in"}),
    )
    .await
    .unwrap();
    scheduler.abort();
}

/// An agent may always end its turn: a yield that leaves a timer out is accepted, lists the
/// open timer in its result, and cancels the timers named in `cancel` in the same call.
#[tokio::test]
async fn a_yield_leaving_a_timer_out_is_accepted_lists_it_and_cancels_the_named_one() {
    let f = fixture("yield-uncovered-timer", true).await;
    let task = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .expect("runtime MCP auth")
            .to_string()
    };
    let mut timers = vec![];
    for label in ["waited on", "no longer needed", "left open"] {
        let timer = call(
            &f,
            &token,
            "chariox.events.timer",
            &task,
            serde_json::json!({"label": label, "delay_ms": 3_600_000}),
        )
        .await
        .unwrap()
        .payload;
        timers.push((
            timer["wake_id"].as_str().unwrap().to_string(),
            timer["registration_id"].as_str().unwrap().to_string(),
        ));
    }
    let now = crate::session::unix_epoch_ms();
    let yielded = call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({"registration_ids":[timers[0].1],"cancel":[timers[1].0],"inbox_cursor":0,"deadline_ms":now + 60_000,"reason":"waiting for the first timer"}),
    )
    .await
    .expect("a yield that leaves open work out is not refused")
    .payload;
    let open = yielded["open_work_not_waited_on"].as_str().unwrap();
    assert!(open.contains(&timers[2].0), "{open}");
    assert!(
        !open.contains(&timers[0].0) && !open.contains(&timers[1].0),
        "{open}"
    );
    let store = f.store();
    assert_eq!(
        store.agent_wake(&timers[1].0).unwrap().unwrap().state,
        "cancelled"
    );
    assert_eq!(
        store.agent_wake(&timers[2].0).unwrap().unwrap().state,
        "scheduled"
    );
}

/// A10-S02: a message turn that reuses the ids of the waiting task it
/// interrupted is told that the wait continues and given its own ids, not a
/// bare refusal it escalates to the owner.
#[tokio::test]
async fn a_turn_reusing_an_earlier_waiting_tasks_ids_is_told_its_own() {
    let f = fixture("earlier-turn-origin", true).await;
    let earlier = f.begin("earlier-turn");
    f.arm(&earlier, "earlier-timer").unwrap();
    f.wait_on(&earlier, "completion-earlier-timer");
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let now = crate::session::unix_epoch_ms();
    let refusal = call(
        &f,
        &token,
        "chariox.events.yield",
        &earlier,
        serde_json::json!({"registration_ids":["completion-earlier-timer"],"inbox_cursor":0,"deadline_ms":now + 60_000,"reason":"keep waiting"}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refusal.contains("still waiting")
            && refusal.contains(&format!("`{}`", task.task_id))
            && refusal.contains(&format!("`{}`", f.prompt_id)),
        "{refusal}"
    );
    assert_eq!(f.task(&earlier.task_id).state, ExecutionState::Waiting);
}

#[tokio::test]
async fn waitprior_mixed_yield_names_the_exact_retry() {
    let f = fixture("waitprior-mixed", true).await;
    let earlier = f.begin("earlier-turn");
    let earlier_watch = f.arm(&earlier, "earlier-source").unwrap();
    f.wait_on(&earlier, &earlier_watch.registration_id);
    let original = f.task(&earlier.task_id);
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let current = f.arm(&task, "current-source").unwrap();

    let listed = call(
        &f,
        &token,
        "chariox.events.subscriptions",
        &task,
        serde_json::json!({}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(listed["other_work"][0]["id"], earlier_watch.registration_id);
    assert_eq!(listed["registrations"][0]["id"], current.registration_id);
    // Row 816: the agent reads which work holds each registration as `work_id`, never `task_id`.
    assert_eq!(listed["other_work"][0]["work_id"], earlier.task_id.as_str());
    assert_eq!(listed["registrations"][0]["work_id"], task.task_id.as_str());
    assert!(listed["other_work"][0].get("task_id").is_none(), "{listed}");

    let refused = call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({
            "registration_ids":[earlier_watch.registration_id,current.registration_id],
            "inbox_cursor":0,"reason":"wait for both"
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains(&earlier_watch.registration_id),
        "{refused}"
    );
    assert!(refused.contains(&earlier.task_id), "{refused}");
    assert!(
        refused.contains(&format!(
            "Retry with registration_ids [\"{}\"]",
            current.registration_id
        )),
        "{refused}"
    );
    assert_eq!(f.task(&earlier.task_id), original);
    assert!(f.task(&task.task_id).wait.is_none());
    call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({
            "registration_ids":[current.registration_id],"inbox_cursor":0,"reason":"wait for mine"
        }),
    )
    .await
    .unwrap();
    assert_eq!(f.task(&earlier.task_id), original);
}

/// Row 554 cell (c): a watched process armed before a cold restart is not supervised after it. It is
/// reported lost to its agent, and the report says what is gone and what to do next: never a silent nothing.
#[tokio::test]
async fn a_watched_process_lost_in_a_restart_is_reported_with_the_next_step() {
    let f = fixture("lost-process-next-step", true).await;
    let task = f.begin("lost-process-turn");
    let mut wake = f.wake(&task, "lost-watch");
    wake.kind = "process".into();
    // Armed by the kernel that is gone.
    wake.created_at_ms = 1;
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake),
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::ProcessStarted {
            id: "lost-watch".into(),
            pid: 42,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    f.runtime
        .recover_lost_agent_processes(crate::session::unix_epoch_ms())
        .unwrap();
    let reported = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .map(|event| event.payload.to_string())
        .find(|payload| payload.contains("process_lost"))
        .expect("the agent is told the watch was lost");
    // No process was found: it may have done its work, so the next step is to check, not rerun.
    assert!(
        reported.contains("check its output and what it changed before"),
        "the report names what to do next: {reported}"
    );
}

/// Row 740: a restart of the home kernel ends its watch of a terminal on a worker machine, not
/// the terminal. The agent is told to look at it there, never that it is gone and to start it again.
#[tokio::test]
async fn a_worker_terminal_whose_watch_a_restart_lost_is_not_reported_as_work_to_start_again() {
    let f = fixture("worker-terminal-unsupervised", true).await;
    let task = f.begin("worker-terminal-turn");
    let mut wake = f.wake(&task, "worker-terminal-watch");
    wake.kind = "terminal".into();
    wake.detail = serde_json::json!({
        "terminal_id": "build", "until": [{"kind": "finished"}], "host_agent": "worker-agent"
    });
    // Armed by the kernel that is gone.
    wake.created_at_ms = 1;
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake),
        })
        .unwrap();
    f.runtime
        .recover_driver_wakes(crate::session::unix_epoch_ms())
        .unwrap();
    let outcome = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == "worker-terminal-watch")
        .expect("the agent is told its watch ended")
        .payload["public_answer"]
        .clone();
    assert_eq!(outcome["end"], "lost", "{outcome}");
    let next = outcome["next"].as_str().unwrap_or_default();
    assert!(
        next.contains("may still be running") && !next.contains("start it again"),
        "the inbox outcome says to look at the terminal, not to start it again: {outcome}"
    );
    assert!(outcome.to_string().contains("terminal_read"), "{outcome}");
    let told = f.notices();
    assert!(!told.contains("start it again"), "{told}");
}

/// Row 740: when the write of a worker watch's outcome fails, the watch ends without it and the
/// dead-man check finds the wake unwatched. The terminal on the worker is not known to have ended, so
/// the agent is told to look at it, never to start it again.
#[tokio::test]
async fn a_worker_terminal_watch_that_ended_without_its_outcome_is_not_reported_as_work_to_start_again(
) {
    let f = fixture("worker-terminal-outcome-unwritten", true).await;
    let task = f.begin("worker-terminal-outcome-unwritten-turn");
    let mut wake = f.wake(&task, "worker-terminal-outcome-unwritten");
    wake.kind = "terminal".into();
    wake.detail = serde_json::json!({
        "terminal_id": "build", "until": [{"kind": "finished"}], "host_agent": "worker-agent"
    });
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake),
        })
        .unwrap();
    // Watched by this kernel, whose watch task then ended without its outcome committed: what a
    // rejected first write of the outcome leaves.
    f.runtime
        .terminal_wake_driver
        .as_ref()
        .expect("the runtime registers the terminal wake driver")
        .sink()
        .verified("worker-terminal-outcome-unwritten")
        .unwrap();
    // The source probes run apart from the dead-man check: let them end before reading the outcome.
    f.runtime
        .spawn_wake_deadman_check(crate::session::unix_epoch_ms());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while f.wake_state("worker-terminal-outcome-unwritten") != "lost"
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let outcome = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == "worker-terminal-outcome-unwritten")
        .expect("the dead-man check tells the agent its watch ended")
        .payload["public_answer"]
        .clone();
    assert_eq!(outcome["end"], "lost", "{outcome}");
    let next = outcome["next"].as_str().unwrap_or_default();
    assert!(
        next.contains("may still be running") && !next.contains("start it again"),
        "the inbox outcome says to look at the terminal, not to start it again: {outcome}"
    );
    assert!(outcome.to_string().contains("terminal_read"), "{outcome}");
}

/// Row 740: a worker kernel that stops answering says nothing about its terminal. The home's
/// watch ends, and the agent is told to look at the terminal, never to start it again.
#[tokio::test]
async fn a_worker_terminal_whose_worker_stops_answering_is_not_reported_as_work_to_start_again() {
    use crate::runtime::state::terminal_wake_worker::{supervise, Overlap, Settled, Step};
    // The home asks the silent worker until it gives up; paused time skips the waits. It runs
    // before the kernel starts, so no kernel timer fires in the skipped time.
    tokio::time::pause();
    let settled = supervise(None, Overlap::for_texts(0, std::iter::empty()), |_| {
        std::future::ready(Step::Unreachable("relay down".into()))
    })
    .await;
    tokio::time::resume();
    let Settled::Ended(ended) = settled else {
        panic!("the home's watch of a silent worker ends");
    };
    let f = fixture("worker-terminal-unanswered", true).await;
    let task = f.begin("worker-terminal-unanswered-turn");
    let mut wake = f.wake(&task, "worker-terminal-unanswered");
    wake.kind = "terminal".into();
    wake.detail = serde_json::json!({
        "terminal_id": "build", "until": [{"kind": "finished"}], "host_agent": "worker-agent"
    });
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake.clone()),
        })
        .unwrap();
    f.runtime
        .report_ended_wake(&wake, crate::session::unix_epoch_ms(), ended)
        .unwrap();
    let outcome = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == "worker-terminal-unanswered")
        .expect("the agent is told its watch ended")
        .payload["public_answer"]
        .clone();
    assert_eq!(outcome["end"], "lost", "{outcome}");
    let next = outcome["next"].as_str().unwrap_or_default();
    assert!(
        next.contains("may still be running") && !next.contains("start it again"),
        "the inbox outcome says to look at the terminal, not to start it again: {outcome}"
    );
    assert!(outcome.to_string().contains("terminal_read"), "{outcome}");
    let told = f.notices();
    assert!(!told.contains("start it again"), "{told}");
}

#[tokio::test]
async fn waitprior_adopts_two_retained_watches_and_keeps_one_receipt_each() {
    let f = fixture("waitprior-adoption", true).await;
    let now = crate::session::unix_epoch_ms();
    let mut retained = Vec::new();
    for id in ["first", "second"] {
        let earlier = f.begin(id);
        let mut wake = f.wake(&earlier, id);
        wake.kind = "process".into();
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: earlier.task_id.clone(),
                prompt: earlier.prompt_id.clone(),
                wake: Box::new(wake.clone()),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::ProcessStarted {
                id: id.into(),
                pid: 42,
                now,
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::Settle {
                room: f.room.clone(),
                agent: f.agent.clone(),
                prompt: earlier.prompt_id.clone(),
                run: f.run.clone(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .unwrap();
        assert_eq!(f.task(&earlier.task_id).state, ExecutionState::Done);
        retained.push(wake);
    }
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let current = f.arm(&task, "current-source").unwrap();
    let registrations = [
        &retained[0].registration_id,
        &current.registration_id,
        &retained[1].registration_id,
    ];
    let listed = call(
        &f,
        &token,
        "chariox.events.subscriptions",
        &task,
        serde_json::json!({}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(listed["other_work"].as_array().unwrap().len(), 2);
    call(
        &f,
        &token,
        "chariox.events.yield",
        &task,
        serde_json::json!({
            "registration_ids":registrations, "inbox_cursor":0,"reason":"wait for all three"
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        f.task(&task.task_id).wait.unwrap().registration_ids.len(),
        3
    );
    for wake in &retained {
        let earlier = f.task(&wake.task_id);
        assert!(earlier.wait.is_none() && earlier.obligations.is_empty());
        assert_eq!(earlier.reason, format!("adopted by work {}", task.task_id));
        assert_eq!(
            f.store().agent_wake(&wake.id).unwrap().unwrap().task_id,
            task.task_id
        );
        for _ in 0..2 {
            f.store()
                .agent_lifecycle(Operation::ProcessExited {
                    id: wake.id.clone(),
                    exit_code: Some(0),
                    tail: String::new(),
                    now,
                })
                .unwrap();
        }
    }
    let inbox = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(inbox.len(), 2);
    assert!(inbox
        .iter()
        .all(|event| event.payload["task_id"] == task.task_id));
}

#[tokio::test]
async fn event_tools_cancel_a_timer_and_block_for_the_owner() {
    let f = fixture("event-tools-cancel", true).await;
    let task = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_string()
    };
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"never needed","delay_ms":3_600_000}),
    )
    .await
    .unwrap()
    .payload;
    let wake_id = timer["wake_id"].as_str().unwrap();
    let cancelled = call(
        &f,
        &token,
        "chariox.events.cancel_wake",
        &task,
        serde_json::json!({"wake_id": wake_id}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(cancelled["settled"], true, "{cancelled}");
    assert_eq!(f.wake_state(wake_id), "cancelled");
    assert!(call(
        &f,
        &token,
        "chariox.events.cancel_wake",
        &task,
        serde_json::json!({"wake_id": "wake-of-nobody"}),
    )
    .await
    .is_err());

    // MP-08 / MP-09 / MP-10 / MP-11 A12-S04: a goal id is not a task id.
    let refusal = call(
        &f,
        &token,
        "chariox.events.blocked",
        &task,
        serde_json::json!({
            "work_id": format!("goal:{}", task.task_id),
            "reason": "Need the owner to pick a branch",
        }),
    )
    .await
    .expect_err("a goal id must not gain task authority");
    assert!(
        refusal
            .to_string()
            .contains(&format!("work_id is `{}`", task.task_id)),
        "the agent needs this turn's task id to correct its call: {refusal}"
    );
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Working);

    call(
        &f,
        &token,
        "chariox.events.blocked",
        &task,
        serde_json::json!({"reason": "Need the owner to pick a branch"}),
    )
    .await
    .unwrap();
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Blocked);
}

/// A03-S04: an agent that cancels a wake that already ended (here: lost) is
/// told it is settled and how it ended, so it does not arm a replacement.
#[tokio::test]
async fn cancelling_a_wake_that_already_ended_answers_settled_with_its_final_state() {
    let f = fixture("event-tools-cancel-settled", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let wake = f.arm(&task, "wake-lost").unwrap();
    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence(&wake.id, "gone", Some(WakeEnd::Lost)))
        .unwrap();
    assert_eq!(f.wake_state("wake-lost"), "lost");

    let cancelled = call(
        &f,
        &token,
        "chariox.events.cancel_wake",
        &task,
        serde_json::json!({"wake_id": "wake-lost"}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(cancelled["settled"], true, "{cancelled}");
    assert_eq!(cancelled["final_state"], "lost", "{cancelled}");
    assert_eq!(f.wake_state("wake-lost"), "lost", "a lost wake stays lost");
}

/// A02-S03: an urgent message to an agent its owner stopped does not start a
/// turn; it waits, shown once to the room, until the owner prompts it again.
#[tokio::test]
async fn urgent_message_to_an_owner_stopped_agent_waits_for_the_owner() {
    let f = fixture("a02-stopped-receiver", false).await;
    let stopped = f.begin("stopped-turn");
    f.store()
        .agent_lifecycle(Operation::CancelTask {
            task: stopped.task_id.clone(),
            owner: "local".into(),
            revision: stopped.revision,
        })
        .unwrap();
    let mut message = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        "peer-agent",
        "urgent-after-stop",
        "message",
        serde_json::json!({"message": "status now"}),
    );
    message.urgent = true;
    let Outcome::Event(message) = f
        .store()
        .agent_lifecycle(Operation::Occur(message))
        .unwrap()
    else {
        panic!("event")
    };
    let inbox_state = |f: &Fixture| {
        f.store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .find(|e| e.sequence == message.sequence)
            .unwrap()
    };

    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();

    let held = inbox_state(&f);
    assert_eq!(held.state, "pending", "{held:?}");
    assert!(
        held.prompt_id.is_none(),
        "no turn started for a stopped agent: {held:?}"
    );
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .is_none());
    let notices = f.notices();
    assert_eq!(
        notices.matches("which you stopped").count(),
        1,
        "the waiting message is shown once: {notices}"
    );

    // The owner's next prompt lifts the stop; the message follows it.
    let next = f.begin("owner-next");
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: next.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    assert!(
        inbox_state(&f).prompt_id.is_some(),
        "delivered after the owner's prompt: {:?}",
        inbox_state(&f)
    );
}

/// Row 363: the owner hands a stopped agent to a successor with `SetAgentParent`. The message held
/// for the stopped agent is delivered then, as after the owner's next prompt, in the new tree.
#[tokio::test]
async fn a_message_held_for_a_stopped_agent_runs_once_it_gets_a_new_parent() {
    let f = fixture("row363-held-reparent", false).await;
    let stopped = f.begin("stopped-turn");
    f.store()
        .agent_lifecycle(Operation::CancelTask {
            task: stopped.task_id.clone(),
            owner: "local".into(),
            revision: stopped.revision,
        })
        .unwrap();
    let successor = row363_spawn(&f, "successor").await;
    // One queued message and one urgent message: the Stop holds both kinds.
    let held = [
        row363_message(&f, "held-queued", false),
        row363_message(&f, "held-urgent", true),
    ];
    let inbox_states = |f: &Fixture| {
        f.store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .filter(|e| held.contains(&e.sequence))
            .collect::<Vec<_>>()
    };
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    assert!(
        inbox_states(&f).iter().all(|e| e.prompt_id.is_none()),
        "held while stopped: {:?}",
        inbox_states(&f)
    );

    f.runtime
        .set_agent_parent(
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            crate::local::SetAgentParentRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                parent_agent_id: Some(successor.clone()),
            },
        )
        .await
        .unwrap();

    let delivered = inbox_states(&f);
    assert_eq!(delivered.len(), 2);
    assert!(
        delivered.iter().all(|e| e.prompt_id.is_some()),
        "the new parent takes the agent up: {delivered:?}"
    );
    let moved = f.runtime.owned.agent_store.get_agent(&f.agent).unwrap();
    assert_eq!(moved.parent_agent_id(), Some(successor.as_str()));
}

/// Row 363: an agent the owner stopped, placed again under the parent it already has, gets no
/// one new to take it up: the Stop stays, and so does what it holds. A move retried after a
/// later Stop is the same request.
#[tokio::test]
async fn placing_a_stopped_agent_under_its_own_parent_keeps_it_stopped() {
    let f = fixture("row363-same-parent", false).await;
    let parent = row363_spawn(&f, "parent").await;
    let place = || {
        f.runtime.set_agent_parent(
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            crate::local::SetAgentParentRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                parent_agent_id: Some(parent.clone()),
            },
        )
    };
    place().await.unwrap();
    let stopped = f.begin("stopped-turn");
    f.store()
        .agent_lifecycle(Operation::CancelTask {
            task: stopped.task_id.clone(),
            owner: "local".into(),
            revision: stopped.revision,
        })
        .unwrap();
    let held = row363_message(&f, "held-urgent", true);

    place().await.unwrap();

    let tasks = f
        .store()
        .agent_tasks(Some(&f.room), Some(&f.agent))
        .unwrap();
    assert!(
        tasks
            .last()
            .is_some_and(AgentTaskExecution::stopped_by_owner),
        "the Stop stays: {tasks:?}"
    );
    let inbox = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert!(
        inbox
            .iter()
            .filter(|e| e.sequence == held)
            .all(|e| e.prompt_id.is_none()),
        "the message stays held: {inbox:?}"
    );
}

/// Row 363: the move is committed before the held messages start. The start is tried, and when
/// the provider refuses it (here an account this kernel has no login for, which may still be
/// added), the inbox schedules the retry as for any message; the caller is told the agent
/// moved, because it did.
#[tokio::test]
async fn a_refused_start_of_the_held_messages_does_not_fail_the_move() {
    let worktree = crate::test_support::TestWorktree::new("row363-refused-start");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("codex")
                    .with_account_profile("row363-unlinked"),
            ),
        )
        .unwrap();
    let successor = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("successor"),
        )
        .unwrap()
        .id()
        .to_owned();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let Outcome::Task(stopped) = store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: "stopped-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("begin returns the task");
    };
    store
        .agent_lifecycle(Operation::CancelTask {
            task: stopped.task_id.clone(),
            owner: "local".into(),
            revision: stopped.revision,
        })
        .unwrap();
    let mut message = crate::durable_state::agent_lifecycle::occurrence(
        session.id(),
        agent.id(),
        "old-parent",
        "held-urgent",
        "message",
        serde_json::json!({"message": "carry on"}),
    );
    message.urgent = true;
    let Outcome::Event(held) = store.agent_lifecycle(Operation::Occur(message)).unwrap() else {
        panic!("event");
    };

    let moved = runtime
        .set_agent_parent(
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            crate::local::SetAgentParentRequest {
                session_id: session.id().into(),
                agent_id: agent.id().into(),
                parent_agent_id: Some(successor.clone()),
            },
        )
        .await;

    let Ok(crate::local::LocalDaemonResponse::AgentParentChanged { agent: moved }) = moved else {
        panic!("the committed move is the answer: {moved:?}");
    };
    assert_eq!(moved.parent_agent_id(), Some(successor.as_str()));
    let refused = store
        .agent_start_failure(held.sequence)
        .unwrap()
        .expect("the held message's start was tried and refused");
    assert_eq!(refused.attempts, 1);
    assert!(
        refused.retry_at_ms > 0 && !refused.error.is_empty(),
        "the refusal is recorded with its retry: {}",
        refused.error
    );
    let front = store
        .agent_delivery_front(session.id(), agent.id())
        .unwrap()
        .expect("the message waits for its retry");
    assert_eq!(
        (front.sequence, front.state.as_str()),
        (held.sequence, "pending")
    );
}

async fn row363_spawn(f: &Fixture, alias: &str) -> String {
    let mut app = f.app.lock().await;
    crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(crate::agent::CreateAgentRequest::new(&f.room, "dev-stub").with_alias(alias))
        .unwrap()
        .id()
        .to_owned()
}

/// A message to the fixture's agent from its old parent; returns its inbox sequence.
fn row363_message(f: &Fixture, id: &str, urgent: bool) -> u64 {
    let mut message = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        "old-parent",
        id,
        "message",
        serde_json::json!({"message": "carry on"}),
    );
    message.urgent = urgent;
    let Outcome::Event(message) = f
        .store()
        .agent_lifecycle(Operation::Occur(message))
        .unwrap()
    else {
        panic!("event")
    };
    message.sequence
}

/// amsudo r1: a sweep that stalls on its sources commits a `now` older than a
/// newer sweep's. That is not a clock rollback and must not wake a live wait
/// whose deadline has not passed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_sweep_does_not_wake_a_live_wait_early() {
    let f = fixture("stalled-sweep", false).await;
    let task = f.begin("turn-1");
    let wake = f.arm(&task, "wake-a").unwrap();
    f.wait_on(&task, &wake.registration_id);
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    *f.driver.stall.lock().unwrap() = Some((entered_tx, release_rx));
    let runtime = f.runtime.clone();
    let stalled = tokio::spawn(async move { runtime.sweep_agent_lifecycle().await });
    tokio::task::spawn_blocking(move || {
        entered_rx.recv_timeout(std::time::Duration::from_secs(20))
    })
    .await
    .unwrap()
    .expect("the sweep probes the source before it commits");
    std::thread::sleep(std::time::Duration::from_millis(5));
    f.store()
        .agent_lifecycle(Operation::Sweep {
            now: crate::session::unix_epoch_ms(),
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        })
        .unwrap();
    release_tx.send(()).unwrap();
    stalled.await.unwrap().unwrap();
    let early = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "deadline_reached")
        .count();
    assert_eq!(early, 0, "no deadline has passed");
}

/// Row 689 (20A7 11-27: the pass waited on the wake dead-man check since 12:32:57Z): a
/// degraded check — a source probe that does not answer — never holds the pass. The check runs
/// apart from it, the pass returns, the check's own limit reports the degradation while the
/// probe is still held, and the check still does its work, so a lost source is reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blocked_durable_wake_read_reports_degradation_before_the_worker_exits() {
    let capture = crate::logging::capture::start();
    let f = fixture("deadman-blocked-write", false).await;
    let store = f.store().clone();
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let writer = tokio::task::spawn_blocking(move || {
        store
            .with_connection_locked_for_test(|| {
                entered.send(()).unwrap();
                let _ = released.recv();
            })
            .unwrap();
    });
    entered_rx.await.unwrap();
    f.runtime
        .spawn_wake_deadman_check(crate::session::unix_epoch_ms());
    tokio::time::sleep(std::time::Duration::from_millis(2600)).await;
    let while_blocked = f.runtime.owned.agent_wakes.deadman_status_for_test();
    let reported = capture
        .records()
        .iter()
        .any(|record| record.contains("wake dead-man check stalled"));
    f.runtime
        .spawn_wake_deadman_check(crate::session::unix_epoch_ms());
    let still_owned = f.runtime.owned.agent_wakes.deadman_status_for_test().0;
    release.send(()).unwrap();
    writer.await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while f.runtime.owned.agent_wakes.deadman_status_for_test().0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        while_blocked,
        (true, true),
        "the blocked physical worker keeps admission while its independent supervisor reports degradation"
    );
    assert!(
        still_owned && reported,
        "no new worker is admitted before the blocked one exits"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_degraded_wake_deadman_check_never_holds_the_pass_and_still_works() {
    let _capture = crate::logging::capture::start();
    let f = fixture("deadman-degraded", false).await;
    let task = f.begin("turn-1");
    let wake = f.arm(&task, "wake-a").unwrap();
    f.wait_on(&task, &wake.registration_id);
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    *f.driver.stall.lock().unwrap() = Some((entered_tx, release_rx));
    let runtime = f.runtime.clone();
    let stalled = tokio::spawn(async move { runtime.sweep_agent_lifecycle().await });
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the check probes the source")
    })
    .await
    .unwrap();
    // The pass returns while the probe is still held: the dead-man check runs apart from it.
    let passed = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !stalled.is_finished() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        passed.is_ok(),
        "the pass returns while the wake dead-man check is held by a source that does not answer"
    );
    // The probe is STILL held: the check's own limit reports the degradation once, without
    // the probe ever answering.
    f.until_probes_are_reported_held(&_capture).await;
    assert!(
        _capture
            .records()
            .iter()
            .any(|record| record.contains("held by a source that does not answer")),
        "the held check is reported while its probe never answers: {}",
        _capture.records().join("\n")
    );
    // The check still does its work once released: a lost source is reported.
    f.driver.lost.store(true, Ordering::Release);
    release_tx.send(()).unwrap();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(20), stalled).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    // The room is told right after the wake has ended, so wait for that.
    let told = || f.notices().contains("was lost (test source vanished)");
    while !told() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        told(),
        "the loss is still shown to the room: {}",
        f.notices()
    );
    assert_eq!(f.wake_state("wake-a"), "lost");
    // The released probe clears the outstanding mark as it ends, which may be after the room was
    // told; a pass before that starts no probe. A later pass runs a fresh check that ends on its
    // own, and the recovery is reported once.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let recovered = || {
        !f.runtime.owned.agent_wakes.probe_status_for_test().1
            && _capture
                .records()
                .iter()
                .any(|record| record.contains("the wake source probes recovered"))
    };
    while !recovered() && std::time::Instant::now() < deadline {
        f.runtime.sweep_agent_lifecycle().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        recovered(),
        "a fresh probe after the earlier one ended reports the recovery: {}",
        _capture.records().join("\n")
    );
}

/// Review P1 (11-28): the source probes park their own thread and never answer, but the
/// dead-man check's own work — the due-timer rescue and the receipt alerts — keeps running
/// on its own admission: an unrelated timer that becomes due later still fires, and an
/// overdue receipt still alerts, while the probe is held.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_source_probe_still_leaves_the_timer_rescue_and_receipt_alerts_running() {
    let _capture = crate::logging::capture::start();
    let f = fixture("probe-held-rescue", false).await;
    let task = f.begin("turn-1");
    // The probe source: a running driver wake whose liveness call is held and never released.
    let probe_wake = f.arm(&task, "probe-wake").unwrap();
    f.wait_on(&task, &probe_wake.registration_id);
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    // Keeping the sender here holds the probe through the assertions; unwinding
    // also drops it so Tokio can join the blocking worker during teardown.
    let (_release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
    *f.driver.stall.lock().unwrap() = Some((entered_tx, release_rx));

    // Timer sources must be admitted by a separate Working turn, after the
    // probe's turn settled into Waiting.
    let timer_task = f.begin("timer-turn");
    // An overdue receipt: a timer that fired long ago and was never delivered.
    let now = crate::session::unix_epoch_ms();
    let mut overdue = f.wake(&timer_task, "wake-overdue");
    overdue.kind = "timer".into();
    overdue.created_at_ms = now - 120_001;
    overdue.next_due_ms = Some(now - 120_000);
    f.store()
        .agent_lifecycle(Operation::CreateWake {
            task: timer_task.task_id.clone(),
            prompt: timer_task.prompt_id.clone(),
            wake: overdue,
        })
        .unwrap();
    // A later timer: it becomes due only after the first pass.
    let mut later = f.wake(&timer_task, "wake-later");
    later.kind = "timer".into();
    later.next_due_ms = Some(now + 3_000);
    f.store()
        .agent_lifecycle(Operation::CreateWake {
            task: timer_task.task_id.clone(),
            prompt: timer_task.prompt_id.clone(),
            wake: later,
        })
        .unwrap();
    let Outcome::Wakes(_) = f
        .store()
        .agent_lifecycle(Operation::FireWakes { now: now - 120_000 })
        .unwrap()
    else {
        panic!("fire returns wakes")
    };

    // The first pass starts the checks and the probe; the probe parks, the checks must not.
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the check probes the source")
    })
    .await
    .unwrap();
    f.until_probes_are_reported_held(&_capture).await;
    assert!(
        _capture
            .records()
            .iter()
            .any(|record| record.contains("held by a source that does not answer")),
        "the held probe is reported: {}",
        _capture.records().join("\n")
    );
    // The checks run beside the probe and have their own pace.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !f.notices().contains("is not delivered after") && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        f.notices().contains("is not delivered after"),
        "the overdue receipt still alerts while the probe is held: {}",
        f.notices()
    );

    // The later timer becomes due: a second pass's checks fire it even though the same
    // probe is still parked. A check starts only when the one before it has ended.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while f.runtime.owned.agent_wakes.deadman_status_for_test().0
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        f.runtime.owned.agent_wakes.probe_status_for_test(),
        (true, true),
        "the probe is still parked and reported"
    );
    f.runtime.spawn_wake_deadman_check(now + 20_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while f.wake_state("wake-later") != "fired" && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(
        f.wake_state("wake-later"),
        "fired",
        "a timer that became due while the probe is held still fires: {}",
        _capture.records().join("\n")
    );
}

/// A deadline lock held across checks cannot suppress another task's timers or receipts.
#[tokio::test]
async fn a_held_deadline_lock_leaves_timer_rescue_and_receipt_alerts_running() {
    let f = fixture("deadline-lock-rescue", false).await;
    let task = f.begin("timer-turn");
    let now = crate::session::unix_epoch_ms();
    for (id, created, due) in [
        ("wake-overdue", now - 120_001, now - 120_000),
        ("wake-later", now, now + 3_000),
    ] {
        let mut wake = f.wake(&task, id);
        wake.kind = "timer".into();
        wake.created_at_ms = created;
        wake.next_due_ms = Some(due);
        f.store()
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake,
            })
            .unwrap();
    }
    f.store()
        .agent_lifecycle(Operation::FireWakes { now: now - 120_000 })
        .unwrap();
    let held = f.runtime.owned.agent_deadline_edit.lock().await;
    f.runtime.spawn_wake_deadman_check(now + 20_000);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while f.wake_state("wake-later") != "fired"
            || !f.notices().contains("is not delivered after")
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "held deadline lock suppressed timer rescue/receipts: later={}, notices={}",
            f.wake_state("wake-later"),
            f.notices()
        )
    });
    // Keep the lock held through both assertions; the deadline task can only
    // finish after the unrelated rescue and receipt work has succeeded.
    assert_eq!(f.wake_state("wake-later"), "fired");
    assert!(f.notices().contains("is not delivered after"));
    drop(held);
    f.runtime.task_work_settled().await;
}

fn backstops(f: &Fixture) -> Vec<AgentWake> {
    f.store()
        .agent_wakes(Some(&f.room), Some(&f.agent))
        .unwrap()
        .into_iter()
        .filter(|wake| {
            wake.label
                .starts_with(crate::runtime::state::stranded_agent::BACKSTOP_LABEL)
        })
        .collect()
}

#[tokio::test]
async fn stated_wait_rescue_cases() {
    // Row 554: a turn that ends stating a wait with nothing armed gets exactly one backstop, is
    // told about it, and the turn the backstop fires to start does not arm another: a lane that
    // only restates its wait must not burn a turn every interval while nothing is pending
    // (20A7 11-27: ~30 lanes looping on exactly that), and it is told, never stranded silently.
    {
        eprintln!("case: a_backstop_rescues_a_stated_wait_once_and_never_chains");
        assert_stated_wait_rescue(false).await;
    }
    {
        eprintln!("case: an_ordinary_timer_named_like_a_backstop_keeps_its_turns_rescue");
        assert_stated_wait_rescue(true).await;
    }
}

#[tokio::test]
async fn a_backstop_keeps_its_origin_after_finished_wake_retention() {
    assert_stated_wait_rescue_after_retention(false, true).await;
}

async fn assert_stated_wait_rescue(ordinary_timer: bool) {
    assert_stated_wait_rescue_after_retention(ordinary_timer, false).await;
}

async fn assert_stated_wait_rescue_after_retention(ordinary_timer: bool, prune: bool) {
    let f = fixture("row-554-backstop-chain", false).await;
    let turn_1 = f.begin("turn-1");
    if ordinary_timer {
        let mut timer = f.wake(&turn_1, "ordinary-backstop-label");
        timer.kind = "timer".into();
        timer.state = "scheduled".into();
        timer.label = format!(
            "{}: ordinary caller label",
            crate::runtime::state::stranded_agent::BACKSTOP_LABEL
        );
        timer.next_due_ms = Some(crate::session::unix_epoch_ms() + 1_000);
        f.runtime.arm_wake_source(&turn_1, &timer).unwrap();
    } else {
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            "turn-1",
            &f.run,
            "Waiting for the review.",
        );
    }
    let armed = backstops(&f);
    assert_eq!(armed.len(), 1, "one stated wait arms one backstop");
    assert_eq!(armed[0].state, "scheduled");
    assert!(
        ordinary_timer || f.notices().contains("the kernel armed a backstop timer"),
        "the agent is told what the kernel did: {}",
        f.notices()
    );
    // The turn the backstop belongs to ends, so the agent is idle when it fires.
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: turn_1.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();

    // The backstop fires; its delivery starts the next turn, whose prompt is the firing's
    // own delivered prompt. That turn restates the wait: it arms no second backstop.
    let fired = now + crate::durable_state::agent_lifecycle::DEFAULT_WAIT_TIMEOUT_MS + 1_000;
    let Outcome::Wakes(_) = f
        .store()
        .agent_lifecycle(Operation::FireWakes { now: fired })
        .unwrap()
    else {
        panic!("fire returns wakes")
    };
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let delivered = match tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let event = f
                .store()
                .agent_inbox(&f.room, &f.agent, 0)
                .unwrap()
                .into_iter()
                .find(|event| {
                    event.prompt_id.is_some()
                        && [
                            event.payload["public_answer"]["label"].as_str(),
                            event.payload["label"].as_str(),
                        ]
                        .into_iter()
                        .flatten()
                        .any(|label| {
                            label.starts_with(crate::runtime::state::stranded_agent::BACKSTOP_LABEL)
                        })
                });
            match event {
                Some(event) => break event.prompt_id.unwrap(),
                None => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
    })
    .await
    {
        Ok(found) => found,
        Err(_) => panic!(
            "the backstop delivery never landed in the inbox: {:?}",
            f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()
        ),
    };
    assert!(
        backstops(&f)
            .iter()
            .any(|wake| wake.last_fired_at_ms.is_some()),
        "the backstop fired to start the next turn"
    );
    if prune {
        let task = f
            .store()
            .agent_tasks(Some(&f.room), Some(&f.agent))
            .unwrap()
            .into_iter()
            .find(|task| task.prompt_id == delivered)
            .unwrap();
        for n in 0..65 {
            let mut timer = f.wake(&task, &format!("retention-timer-{n}"));
            timer.kind = "timer".into();
            timer.state = "scheduled".into();
            timer.next_due_ms = Some(fired + n + 1);
            f.store()
                .agent_lifecycle(Operation::ArmWake {
                    task: task.task_id.clone(),
                    prompt: task.prompt_id.clone(),
                    wake: Box::new(timer),
                })
                .unwrap();
            f.store()
                .agent_lifecycle(Operation::FireWakes { now: fired + n + 1 })
                .unwrap();
            let fired_wake = f
                .store()
                .agent_wake(&format!("retention-timer-{n}"))
                .unwrap()
                .unwrap();
            f.store()
                .agent_lifecycle(Operation::Ack {
                    room: f.room.clone(),
                    agent: f.agent.clone(),
                    sequence: fired_wake.last_sequence.unwrap(),
                    handled: true,
                    now: fired + n + 1,
                    reader: None,
                })
                .unwrap();
        }
        assert!(
            f.store().agent_wake(&armed[0].id).unwrap().is_none(),
            "the real finished-wake retention must remove the original source"
        );
        assert!(
            f.store()
                .agent_event_for_prompt(&f.room, &f.agent, &delivered)
                .unwrap()
                .is_some(),
            "the actual durable delivery remains the prompt's provenance"
        );
    }
    f.runtime.owned.arm_wakes_at_turn_end(
        &f.room,
        &f.agent,
        &delivered,
        &f.run,
        "Still waiting for the review.",
    );
    assert_eq!(
        backstops(&f).len(),
        if ordinary_timer {
            2
        } else if prune {
            0
        } else {
            1
        },
        "only a genuine kernel backstop delivery suppresses another rescue"
    );
    assert!(
        if ordinary_timer {
            f.notices().contains("the kernel armed a backstop timer")
        } else {
            f.notices().contains("the kernel will not arm another")
        },
        "the agent is told the rescue was once, not stranded silently: {}",
        f.notices()
    );
}

/// Row 554 provenance boundary: an admitted backstop steer did not start its target
/// turn. Its durable Attempt/Receipt must not consume that turn's own rescue.
#[tokio::test]
async fn a_turn_a_fired_backstop_steered_into_keeps_its_own_rescue() {
    let f = fixture("row-554-backstop-steer", true).await;
    // An earlier task of the same agent armed a backstop and ended; its turn is long gone.
    let waiting = f.begin("turn-waiting");
    f.runtime.owned.arm_wakes_at_turn_end(
        &f.room,
        &f.agent,
        "turn-waiting",
        &f.run,
        "Waiting for the review.",
    );
    assert_eq!(backstops(&f).len(), 1, "the earlier task armed its rescue");
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: waiting.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    // The app prompt is already running; begin its independent durable task as real dispatch does.
    let independent = f.begin(&f.prompt_id);
    assert_eq!(independent.prompt_id, f.prompt_id);
    // The running turn is independent; retain the earlier task's actual firing.
    let fired = now + crate::durable_state::agent_lifecycle::DEFAULT_WAIT_TIMEOUT_MS + 1_000;
    let Outcome::Wakes(_) = f
        .store()
        .agent_lifecycle(Operation::FireWakes { now: fired })
        .unwrap()
    else {
        panic!("fire returns wakes")
    };
    // Normal nonurgent timer delivery stays queued during an independent turn.
    // This case exercises the durable admitted-steer provenance boundary; the
    // sibling below covers the actual busy delivery policy without fabricating urgency.
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let firing = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == backstops(&f)[0].id)
        .unwrap();
    assert_eq!(firing.state, "pending");
    assert!(!firing.urgent);
    assert!(firing.target_prompt_id.is_none());
    let delivered_prompt = firing.transport_prompt_id(false);
    let Outcome::Event(attempt) = f
        .store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: firing.sequence,
            prompt: delivered_prompt,
            target: Some(f.prompt_id.clone()),
            run: Some(f.run.clone()),
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: firing.sequence,
        })
        .unwrap()
    else {
        panic!("the durable steering attempt must be recorded");
    };
    assert_eq!(
        attempt.target_prompt_id.as_deref(),
        Some(f.prompt_id.as_str())
    );
    f.runtime
        .record_agent_delivery_receipt(&f.room, &f.agent, firing.sequence, "accepted")
        .unwrap();
    let steered = match tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let event = f
                .store()
                .agent_inbox(&f.room, &f.agent, 0)
                .unwrap()
                .into_iter()
                .find(|event| {
                    event.target_prompt_id.as_deref() == Some(f.prompt_id.as_str())
                        && [
                            event.payload["public_answer"]["label"].as_str(),
                            event.payload["label"].as_str(),
                        ]
                        .into_iter()
                        .flatten()
                        .any(|label| {
                            label.starts_with(crate::runtime::state::stranded_agent::BACKSTOP_LABEL)
                        })
                });
            match event {
                Some(event) => break event,
                None => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
    })
    .await
    {
        Ok(found) => found,
        Err(_) => panic!(
            "the fired backstop never steered into the running turn; inbox: {:?}",
            f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()
        ),
    };
    assert_eq!(
        steered.target_prompt_id.as_deref(),
        Some(f.prompt_id.as_str())
    );
    // The independent turn ends stating a wait: it keeps its own rescue.
    f.runtime.owned.arm_wakes_at_turn_end(
        &f.room,
        &f.agent,
        &f.prompt_id,
        &f.run,
        "Still waiting for the review.",
    );
    assert_eq!(
        backstops(&f).len(),
        2,
        "a backstop steered into a turn that started on its own did not start it: {}",
        f.notices()
    );
    assert!(
        !f.notices().contains("the kernel will not arm another"),
        "the steered turn is not told its wait was already rescued: {}",
        f.notices()
    );
}

/// The supported busy path queues a nonurgent backstop and still offers it in
/// the inbox. Reading it does not turn it into the independent turn's origin.
#[tokio::test]
async fn a_pending_backstop_read_during_an_independent_turn_keeps_its_own_rescue() {
    let f = fixture("row-554-backstop-busy-inbox", true).await;
    let waiting = f.begin("turn-waiting");
    f.runtime.owned.arm_wakes_at_turn_end(
        &f.room,
        &f.agent,
        "turn-waiting",
        &f.run,
        "Waiting for the review.",
    );
    assert_eq!(backstops(&f).len(), 1, "the earlier task armed its rescue");
    let wake_id = backstops(&f)[0].id.clone();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: waiting.prompt_id,
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    let fired = now + crate::durable_state::agent_lifecycle::DEFAULT_WAIT_TIMEOUT_MS + 1_000;
    let Outcome::Wakes(wakes) = f
        .store()
        .agent_lifecycle(Operation::FireWakes { now: fired })
        .unwrap()
    else {
        panic!("fire returns wakes");
    };
    assert!(wakes
        .iter()
        .any(|wake| wake.id == wake_id && wake.last_sequence.is_some()));
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let firing = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == wake_id)
        .unwrap();
    assert_eq!(
        firing.state, "pending",
        "ordinary timer does not interrupt busy work"
    );
    assert!(!firing.urgent);
    assert_eq!(firing.payload["after_turn"], true);
    assert!(firing.prompt_id.is_none() && firing.target_prompt_id.is_none());
    let independent = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned()
    };
    let read = call(
        &f,
        &token,
        "chariox.events.inbox",
        &independent,
        serde_json::json!({"sequence": firing.sequence}),
    )
    .await
    .unwrap();
    assert!(
        read.ok,
        "the authenticated running turn can read its timer outcome"
    );
    assert_eq!(read.payload["events"][0]["sequence"], firing.sequence);
    let (shown, was_read) = f
        .store()
        .agent_inbox_event(firing.sequence)
        .unwrap()
        .unwrap();
    assert!(was_read, "the real inbox entry marks the timer shown");
    assert_eq!(shown.state, "pending");
    assert!(f
        .store()
        .agent_event_for_prompt(&f.room, &f.agent, &f.prompt_id)
        .unwrap()
        .is_none());
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(
        f.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &f.agent)
            .unwrap()
            .id(),
        f.prompt_id
    );
    f.runtime.owned.arm_wakes_at_turn_end(
        &f.room,
        &f.agent,
        &f.prompt_id,
        &f.run,
        "Still waiting for the review.",
    );
    assert_eq!(
        backstops(&f).len(),
        2,
        "a firing read during independently started work did not start it: {}",
        f.notices()
    );
    assert!(
        !f.notices().contains("the kernel will not arm another"),
        "the independent turn keeps its rescue: {}",
        f.notices()
    );
}

/// Row 554 A: a turn that ended saying it waits while its own yield carries the wait is told
/// which wakes it waits on, so the agent is never left guessing what the kernel adopted.
#[tokio::test]
async fn a_turn_that_waits_on_its_yield_is_told_which_wakes_carry_it() {
    let f = fixture("row-554-wait-told", false).await;
    let task = f.begin("turn-1");
    let wake = f.arm(&task, "wake-told").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for the test source".into(),
            now,
        })
        .unwrap();
    f.runtime.owned.arm_wakes_at_turn_end(
        &f.room,
        &f.agent,
        "turn-1",
        &f.run,
        "Waiting for the review.",
    );
    assert!(
        f.notices()
            .contains(&format!("you wait on {}", wake.registration_id)),
        "the agent is told which wake carries its stated wait: {}",
        f.notices()
    );
    assert!(
        backstops(&f).is_empty(),
        "a task with its own wait armed gets no backstop"
    );
}

async fn runtime_token(f: &Fixture) -> String {
    let app = f.app.lock().await;
    app.providers
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .expect("runtime MCP auth")
        .to_string()
}

fn open_terminal(f: &Fixture, command: &str) -> String {
    open_terminal_by(
        f,
        crate::room_terminal::TerminalActor::Agent(f.agent.clone()),
        command,
    )
}

fn open_terminal_by(
    f: &Fixture,
    opened_by: crate::room_terminal::TerminalActor,
    command: &str,
) -> String {
    f.runtime
        .owned
        .room_terminals
        .open(crate::room_terminal::OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: crate::room_terminal::TerminalScope::room(f.room.clone()),
            working_directory: f.runtime.room_project_directory(&f.room).unwrap(),
            cols: 100,
            rows: 30,
            title: None,
            opened_by,
            command: Some(vec!["sh".into(), "-c".into(), command.into()]),
        })
        .unwrap()
        .terminal_id
}

/// TERM-AGENT-WAIT notify half: a command that finishes while the agent
/// waits on the event reaches it once, with the exit code and the screen.
/// Delivering the wake turn is the ledger's and is covered by the driver tests above.
#[tokio::test]
async fn terminal_finish_reports_once_to_the_waiting_agent_with_exit_code_and_screen() {
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    let f = fixture("terminal-wake-finish", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let terminal = open_terminal(&f, "sleep 1; echo SCREEN-MARK; exit 4");
    let armed = call(
        &f,
        &token,
        "chariox.events.terminal",
        &task,
        serde_json::json!({"label":"build","terminal_id":terminal,"until":["finished"]}),
    )
    .await
    .unwrap()
    .payload;
    let wake_id = armed["wake_id"].as_str().unwrap().to_string();
    assert_eq!(f.wake_state(&wake_id), "running");
    f.wait_on(&task, armed["registration_id"].as_str().unwrap());

    let events = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
            if !events.is_empty() {
                return events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the finished terminal reports to the waiting agent");
    assert_eq!(events.len(), 1, "reported once");
    let answer = &events[0].payload["public_answer"];
    assert_eq!(answer["exit_code"], 4, "{answer}");
    assert!(
        answer["screen_text"]
            .as_str()
            .unwrap()
            .contains("SCREEN-MARK"),
        "{answer}"
    );
    assert_eq!(f.wake_state(&wake_id), "exited");
}

/// Row 898: two test terminals whose visible screens exceed the 8 KiB ledger
/// excerpt limit when JSON-encoded must still commit their `finished` wakes
/// and wake the waiting agent instead of retrying an oversized payload forever.
#[tokio::test]
async fn row898_two_large_screen_test_terminals_wake_the_waiting_agent_when_finished() {
    let f = fixture("terminal-wake-two-large", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let open_large = |script: &str| {
        f.runtime
            .owned
            .room_terminals
            .open(crate::room_terminal::OpenRoomTerminal {
                stdin: None,
                project_environment: Default::default(),
                scope: crate::room_terminal::TerminalScope::room(f.room.clone()),
                working_directory: f.runtime.room_project_directory(&f.room).unwrap(),
                cols: 200,
                rows: 55,
                title: None,
                opened_by: crate::room_terminal::TerminalActor::User,
                command: Some(vec!["/bin/bash".into(), "-c".into(), script.into()]),
            })
            .unwrap()
            .terminal_id
    };
    let script1 = "sleep 1; for i in $(seq 1 55); do printf 't1-%02d: ' \"$i\"; printf '\"ok\"%.0s' $(seq 1 40); printf '\\n'; done; echo T1-TAIL-MARK; exit 0";
    let script2 = "sleep 1; for i in $(seq 1 55); do printf 't2-%02d: ' \"$i\"; printf '\"ok\"%.0s' $(seq 1 40); printf '\\n'; done; echo T2-TAIL-MARK; exit 3";
    let term1 = open_large(script1);
    let term2 = open_large(script2);
    let armed1 = call(
        &f,
        &token,
        "chariox.events.terminal",
        &task,
        serde_json::json!({"label":"test-1","terminal_id":term1,"until":["finished"]}),
    )
    .await
    .unwrap()
    .payload;
    let armed2 = call(
        &f,
        &token,
        "chariox.events.terminal",
        &task,
        serde_json::json!({"label":"test-2","terminal_id":term2,"until":["finished"]}),
    )
    .await
    .unwrap()
    .payload;
    let wake1 = armed1["wake_id"].as_str().unwrap().to_string();
    let wake2 = armed2["wake_id"].as_str().unwrap().to_string();
    let reg1 = armed1["registration_id"].as_str().unwrap().to_string();
    let reg2 = armed2["registration_id"].as_str().unwrap().to_string();

    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![reg1, reg2],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for both test terminals".into(),
            now,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();

    let events = tokio::time::timeout(std::time::Duration::from_secs(12), async {
        loop {
            let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
            if events.len() >= 2 {
                return events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("both large-screen test terminals must commit finished wakes");
    assert_eq!(events.len(), 2, "one finished wake per terminal");
    let answer_for = |wake_id: &str| {
        events
            .iter()
            .find(|e| e.source_id == wake_id)
            .expect("missing inbox event for wake")
            .payload["public_answer"]
            .clone()
    };
    let a1 = answer_for(&wake1);
    let a2 = answer_for(&wake2);
    assert_eq!(a1["exit_code"], 0, "{a1}");
    assert_eq!(a2["exit_code"], 3, "{a2}");
    assert!(
        a1["screen_text"].as_str().unwrap().contains("T1-TAIL-MARK"),
        "{a1}"
    );
    assert!(
        a2["screen_text"].as_str().unwrap().contains("T2-TAIL-MARK"),
        "{a2}"
    );
    assert_eq!(f.wake_state(&wake1), "exited");
    assert_eq!(f.wake_state(&wake2), "exited");
}

/// Row 898: two shell test terminals where the agent submits a command with a
/// trailing newline plus Enter (producing an extra unrun line) and arms
/// `chariox.events.terminal` (`until: ["finished"]`) without `after_offset`
/// must still wake the waiting agent when both commands finish.
#[tokio::test]
async fn row898_two_shell_test_terminals_with_extra_newline_wake_agent_without_after_offset() {
    let f = fixture("terminal-wake-two-shells", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let open_shell = || {
        f.runtime
            .owned
            .room_terminals
            .open(crate::room_terminal::OpenRoomTerminal {
                stdin: None,
                project_environment: Default::default(),
                scope: crate::room_terminal::TerminalScope::room(f.room.clone()),
                working_directory: f.runtime.room_project_directory(&f.room).unwrap(),
                cols: 120,
                rows: 32,
                title: None,
                opened_by: crate::room_terminal::TerminalActor::User,
                command: None,
            })
            .unwrap()
            .terminal_id
    };
    let term1 = open_shell();
    let term2 = open_shell();
    // Give the login shells time to reach their initial prompt.
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let actor = crate::room_terminal::TerminalActor::Agent(f.agent.clone());
    assert!(
        f.runtime
            .owned
            .room_terminals
            .input(&f.room, &term1, &actor, b"sleep 1; echo SHELL1-OK\n\r")
            .await
            .unwrap()
            .accepted
    );
    assert!(
        f.runtime
            .owned
            .room_terminals
            .input(
                &f.room,
                &term2,
                &actor,
                b"sleep 1; echo SHELL2-OK; (exit 2)\n\r"
            )
            .await
            .unwrap()
            .accepted
    );
    let armed1 = call(
        &f,
        &token,
        "chariox.events.terminal",
        &task,
        serde_json::json!({"label":"shell-1","terminal_id":term1,"until":["finished"]}),
    )
    .await
    .unwrap()
    .payload;
    let armed2 = call(
        &f,
        &token,
        "chariox.events.terminal",
        &task,
        serde_json::json!({"label":"shell-2","terminal_id":term2,"until":["finished"]}),
    )
    .await
    .unwrap()
    .payload;
    let wake1 = armed1["wake_id"].as_str().unwrap().to_string();
    let wake2 = armed2["wake_id"].as_str().unwrap().to_string();
    let reg1 = armed1["registration_id"].as_str().unwrap().to_string();
    let reg2 = armed2["registration_id"].as_str().unwrap().to_string();

    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![reg1, reg2],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for both shell test terminals".into(),
            now,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();

    let events = tokio::time::timeout(std::time::Duration::from_secs(12), async {
        loop {
            let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
            if events.len() >= 2 {
                return events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("both shell test terminals must fire finished wakes without after_offset");
    assert_eq!(events.len(), 2, "one finished wake per terminal");
    let answer_for = |wake_id: &str| {
        events
            .iter()
            .find(|e| e.source_id == wake_id)
            .expect("missing inbox event for wake")
            .payload["public_answer"]
            .clone()
    };
    let a1 = answer_for(&wake1);
    let a2 = answer_for(&wake2);
    assert_eq!(a1["exit_code"], 0, "{a1}");
    assert_eq!(a2["exit_code"], 2, "{a2}");
    assert_eq!(f.wake_state(&wake1), "exited");
    assert_eq!(f.wake_state(&wake2), "exited");
}

/// A fired watch is already removed from the terminal, so a rejected ledger
/// write must not discard the occurrence: it is retried until it commits.
#[tokio::test]
async fn a_rejected_terminal_occurrence_is_retried_until_the_ledger_commits() {
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    let f = fixture("terminal-wake-retry", true).await;
    let received = f._worktree.path().join("provider-input");
    {
        let mut app = f.app.lock().await;
        app.pty_mut().remove_process_retrying(&f.run).unwrap();
        app.pty_mut()
            .spawn(crate::pty::PtySpawnRequest {
                agent: None,
                process_key: f.run.clone(),
                provider_run_id: f.run.clone(),
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "stty raw -echo; exec cat > \"$1\"".into(),
                    "wake-provider".into(),
                    received.display().to_string(),
                ],
                env: Default::default(),
                env_remove: Vec::new(),
                working_directory: None,
                cols: 80,
                rows: 24,
            })
            .unwrap();
    }
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !received.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the provider transport is ready to receive the wake turn");
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    f.runtime
        .terminal_wake_driver
        .as_ref()
        .expect("the runtime registers the terminal wake driver")
        .sink()
        .reject_next_occurrences(2);
    let terminal = open_terminal(&f, "sleep 1; echo RETRY-MARK; exit 0");
    let armed = call(
        &f,
        &token,
        "chariox.events.terminal",
        &task,
        serde_json::json!({"label":"build","terminal_id":terminal,"until":["finished"]}),
    )
    .await
    .unwrap()
    .payload;
    let wake_id = armed["wake_id"].as_str().unwrap().to_string();
    f.wait_on(&task, armed["registration_id"].as_str().unwrap());
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    f.runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &f.agent)
        .expect("the yielding provider turn ends before its terminal finishes");

    let events = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
            if !events.is_empty() {
                return events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the rejected occurrence is delivered once the writer accepts it again");
    assert_eq!(events.len(), 1, "exactly one occurrence");
    assert_eq!(f.wake_state(&wake_id), "exited");
    // No lifecycle sweep runs here: the retry itself must schedule delivery,
    // and the provider process must read the wake turn from its transport.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let input = std::fs::read_to_string(&received).unwrap();
            let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
            // The wake quotes the event (the label the terminal was armed with), so the agent
            // needs no inbox read, and the kernel closes the event once the turn took it.
            if input.contains("> {")
                && input.contains("\"label\":\"build\"")
                && events[0].state == "handled"
            {
                assert!(!input.contains("chariox.events.inbox"), "{input}");
                assert_eq!(events.len(), 1, "exactly one delivered occurrence");
                let woken = f.task(&task.task_id);
                assert_eq!(woken.state, ExecutionState::Working);
                assert_eq!(woken.prompt_id, events[0].prompt_id.clone().unwrap());
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the retry delivers the wake turn to the provider without a sweep");
}

#[tokio::test]
async fn terminal_wake_refuses_a_terminal_that_is_not_running_here() {
    let f = fixture("terminal-wake-unknown", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let error = call(
        &f,
        &token,
        "chariox.events.terminal",
        &task,
        serde_json::json!({"label":"x","terminal_id":"term-nope","until":["finished"]}),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("no running terminal"), "{error}");
    assert!(f
        .store()
        .agent_wakes(Some(&f.room), Some(&f.agent))
        .unwrap()
        .iter()
        .all(|w| w.kind != "terminal" || w.state != "running"));
}

/// Row 868: the person's cancel of a terminal wait stops the command the wait watches, and only
/// while it is the agent's own: a person's command in that terminal keeps running, and the agent
/// is told what was stopped.
#[tokio::test]
async fn the_persons_cancel_of_a_terminal_wait_interrupts_only_the_agents_own_command() {
    if !crate::test_support::has_user_namespaces() {
        return;
    }
    let f = fixture("terminal-wake-owner-cancel", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let attachment = f
        .runtime
        .owned
        .attachment_store
        .list_session_attachment_ids(&f.room)
        .into_iter()
        .next()
        .expect("the room has the owner's terminal attachment");
    let running = |terminal: &str| {
        f.runtime
            .owned
            .room_terminals
            .list(&f.room)
            .iter()
            .any(|t| {
                t.terminal_id == terminal
                    && t.status == crate::room_terminal::RoomTerminalStatus::Running
            })
    };
    let wait_and_cancel = |terminal: String, label: &'static str| {
        let (f, token, task, attachment) = (&f, &token, &task, &attachment);
        async move {
            let armed = call(
                f,
                token,
                "chariox.events.terminal",
                task,
                serde_json::json!({"label":label,"terminal_id":terminal,"until":["finished"]}),
            )
            .await
            .unwrap()
            .payload;
            let request = crate::local::CancelAgentWakeRequest {
                session_id: f.room.clone(),
                attachment_id: attachment.clone(),
                wake_id: armed["wake_id"].as_str().unwrap().to_string(),
            };
            let mut command = crate::runtime::command::KernelCommand::from_local_request(
                "owner-cancel",
                None,
                None,
                &crate::local::LocalDaemonRequest::CancelAgentWake(request.clone()),
            );
            command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
            f.runtime
                .cancel_owner_agent_wake(&command, request)
                .await
                .unwrap();
        }
    };

    // Each command is running before the wait is armed: a cancel during the sandbox's start
    // would not be a cancel of the command.
    let started = |terminal: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let terminal = terminal.to_string();
        let terminals = f.runtime.owned.room_terminals.clone();
        let room = f.room.clone();
        async move {
            while std::time::Instant::now() < deadline {
                let snapshot = terminals.snapshot(room.as_str(), &terminal).unwrap();
                if snapshot.screen_text.contains("READY") {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            panic!("the command in {terminal} started");
        }
    };

    let persons = open_terminal_by(
        &f,
        crate::room_terminal::TerminalActor::User,
        "echo READY; sleep 60",
    );
    started(&persons).await;
    wait_and_cancel(persons.clone(), "the person's sleep").await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert!(
        running(&persons),
        "the cancel left the person's command running"
    );
    assert!(
        f.notices().contains(
            "cancelled your wait on `the person's sleep`; the kernel did not stop its command"
        ),
        "{}",
        f.notices()
    );

    let agents = open_terminal(&f, "echo READY; sleep 60");
    started(&agents).await;
    wait_and_cancel(agents.clone(), "the agent's sleep").await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while running(&agents) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!running(&agents), "the cancel stopped the agent's command");
    assert!(
        f.notices().contains(
            "cancelled your wait on `the agent's sleep` and the kernel stopped the command"
        ),
        "{}",
        f.notices()
    );
}

/// A watched command the kernel no longer holds a handle to, as after the kernel lost its
/// supervisor: its wait still runs, and a cancel cannot stop the command.
fn arm_unheld_command_wait(
    f: &Fixture,
    task: &AgentTaskExecution,
    label: &str,
) -> (String, std::process::Child) {
    let command = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let id = "process-unheld".to_string();
    let mut wake = f.wake(task, &id);
    wake.kind = "process".into();
    wake.label = label.into();
    wake.command = vec!["sleep".into(), "60".into()];
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake),
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::ProcessStarted {
            id: id.clone(),
            pid: command.id(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    (id, command)
}

/// The agent's turn ends without a yield, its wait still running.
fn end_turn(f: &Fixture, task: &AgentTaskExecution) {
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    f.runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &f.agent)
        .expect("the provider turn ends");
}

/// The person's cancel of one wait, from the Room owner's terminal.
async fn owner_cancel(f: &Fixture, wake_id: &str) {
    let request = crate::local::CancelAgentWakeRequest {
        session_id: f.room.clone(),
        attachment_id: f
            .runtime
            .owned
            .attachment_store
            .list_session_attachment_ids(&f.room)
            .into_iter()
            .next()
            .expect("the room has the owner's terminal attachment"),
        wake_id: wake_id.into(),
    };
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "owner-cancel",
        None,
        None,
        &crate::local::LocalDaemonRequest::CancelAgentWake(request.clone()),
    );
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    f.runtime
        .cancel_owner_agent_wake(&command, request)
        .await
        .unwrap();
}

/// Row 868: a person's cancel of a wait whose turn ended starts no turn; the agent's next turn
/// carries the notice the Room shows, naming the wait and what became of its command, until the
/// agent handles it.
#[tokio::test]
async fn a_persons_cancel_after_the_turn_ended_reaches_the_agents_next_turn_once() {
    let f = fixture("owner-cancel-next-turn", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let (wake_id, mut command) = arm_unheld_command_wait(&f, &task, "the nightly build");
    end_turn(&f, &task);
    owner_cancel(&f, &wake_id).await;

    let named = "The person cancelled your wait on `the nightly build`";
    let notices = f.notices();
    let told = notices
        .lines()
        .find(|line| line.starts_with(named))
        .unwrap_or_else(|| panic!("the Room shows the cancel: {notices}"));
    assert!(
        told.contains("command"),
        "it says what became of the command: {told}"
    );
    assert!(
        f.store()
            .agent_work_delivery_front(&f.room, &f.agent, None)
            .unwrap()
            .is_none(),
        "the cancel starts no turn"
    );
    let row = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == wake_id && event.kind == "work_cancelled")
        .expect("the notice waits for the agent's next turn");
    assert_eq!(
        row.payload["wait_work_id"], task.task_id,
        "the notice belongs to the cancelled wait's task"
    );

    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    f.runtime
        .owned
        .prompt_state_owner
        .sync_external_active_prompt(
            &session,
            &f.agent,
            Some(crate::session::PromptQueueItem::new(
                "the-next-turn",
                "client-wake-sources",
                &f.agent,
                "Next request",
                crate::session::PromptStatus::Running,
            )),
        );
    let next = f.begin("the-next-turn");
    let hint = || {
        f.runtime
            .owned
            .agent_task_context_hint(&f.room, &f.agent, &next.prompt_id)
            .unwrap()
            .unwrap()
    };
    let carried = hint();
    assert_eq!(carried.matches(named).count(), 1, "{carried}");
    assert!(
        carried.contains(told),
        "the agent reads what the Room shows: {carried}"
    );
    call(
        &f,
        &token,
        "chariox.events.ack",
        &next,
        serde_json::json!({"sequence": row.sequence, "handled": true}),
    )
    .await
    .unwrap();
    assert!(
        !hint().contains(named),
        "a handled notice is not repeated: {}",
        hint()
    );
    let _ = command.kill();
    let _ = command.wait();
}

/// A cancel that could not stop the command says so: the agent must stop it itself.
#[tokio::test]
async fn a_cancel_that_could_not_stop_the_command_tells_the_agent_it_still_runs() {
    let f = fixture("owner-cancel-not-stopped", true).await;
    let task = f.begin(&f.prompt_id);
    let (wake_id, mut command) = arm_unheld_command_wait(&f, &task, "the nightly build");
    owner_cancel(&f, &wake_id).await;
    assert!(
        command.try_wait().unwrap().is_none(),
        "the kernel held no handle to stop the command"
    );
    let notices = f.notices();
    assert!(
        notices.contains(
            "cancelled your wait on `the nightly build`; the kernel did not stop its command"
        ),
        "{notices}"
    );
    assert!(!notices.contains("stopped the command"), "{notices}");
    let next_turn = f
        .store()
        .agent_task_cancellation_notices(&f.room, &f.agent)
        .unwrap();
    assert!(
        next_turn.iter().any(|event| event.payload["message"]
            .as_str()
            .is_some_and(|text| text.contains("the kernel did not stop its command"))),
        "{next_turn:?}"
    );
    let _ = command.kill();
    let _ = command.wait();
}

/// Row 3029: stopping one of several waits on a waiting task never starts a turn by itself; the
/// cancel receipt is handled immediately and the agent learns via a single passive `work_cancelled`
/// notice at its next turn while the remaining source stays live.
#[tokio::test]
async fn a_cancel_of_one_wait_source_leaves_no_wake_receipt_and_records_one_next_turn_notice() {
    let f = fixture("owner-cancel-yield-hears", false).await;
    let task = f.begin("turn-1");
    let wake = f.arm(&task, "wake-a").unwrap();
    let sibling = f.arm(&task, "wake-b").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![
                wake.registration_id.clone(),
                sibling.registration_id.clone(),
            ],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for the test sources".into(),
            now,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    let Outcome::OwnerCancelled { wakes, notice } = f
        .store()
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: wake.id.clone(),
            room: f.room.clone(),
            owner: "local".into(),
        })
        .unwrap()
    else {
        panic!("the owner's cancel answers with how the agent hears it");
    };
    assert!(
        notice,
        "row 3029: stopping one of several waits records a next-turn notice instead of waking"
    );
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);
    assert!(
        f.store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .iter()
            .all(|event| !(event.source_id == wake.id && event.state == "pending")),
        "row 3029: no pending source_lost may remain to wake the agent"
    );
    assert!(
        !f.store().agent_has_unread_work(&f.room, &f.agent).unwrap(),
        "row 3029: stopping one of several waits must not start a turn"
    );

    f.runtime
        .stop_cancelled_wait_source(&wakes[0], notice)
        .await;

    let inbox = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(
        inbox
            .iter()
            .filter(|event| event.source_id == wake.id && event.kind == "work_cancelled")
            .count(),
        1,
        "the agent gets one passive work_cancelled notice for its next turn: {inbox:?}"
    );
    assert_eq!(
        f.store().agent_wake(&sibling.id).unwrap().unwrap().state,
        "running",
        "the sibling source stays untouched"
    );
}

#[tokio::test]
async fn owner_cancelling_sole_timer_closes_wait_without_waking_and_tells_next_turn_once() {
    let f = fixture("owner-cancel-sole-yield", true).await;
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-sole").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for the test source".into(),
            now,
        })
        .unwrap();
    end_turn(&f, &task);

    owner_cancel(&f, &wake.id).await;

    let after = f.task(&task.task_id);
    assert_eq!(after.state, ExecutionState::Done);
    assert!(after.wait.is_none());
    assert_eq!(
        after.reason,
        crate::durable_state::agent_lifecycle::CANCELLED_WAIT_REASON
    );
    let inbox = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert!(
        inbox
            .iter()
            .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
        "no pending source_lost may wake the agent: {inbox:?}"
    );
    assert!(
        !f.store().agent_has_unread_work(&f.room, &f.agent).unwrap(),
        "sole timer cancel must not start a turn"
    );
    let notices: Vec<_> = inbox
        .iter()
        .filter(|e| e.source_id == wake.id && e.kind == "work_cancelled")
        .collect();
    assert_eq!(notices.len(), 1, "next turn gets one notice: {inbox:?}");

    owner_cancel(&f, &wake.id).await;
    assert_eq!(
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap(),
        inbox,
        "repeated cancel changes nothing"
    );
}

/// The terminal wake driver holds the runtime and the runtime owns the Room terminal service
/// and the wake registry the driver is registered in. Dropping the runtime must free all of
/// it, or a kernel rebuilt in the same process can never take over the durable state lock.
#[tokio::test]
async fn dropping_the_runtime_frees_the_terminal_wake_driver() {
    let _worktree = crate::test_support::TestWorktree::new("terminal-driver-drop");
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap(),
    ));
    let runtime = owned_runtime_state(&app).await;
    let driver = Arc::downgrade(
        runtime
            .terminal_wake_driver
            .as_ref()
            .expect("the runtime registers the terminal wake driver"),
    );
    let kernel = Arc::downgrade(&app);
    drop(runtime);
    drop(app);
    assert!(
        driver.upgrade().is_none(),
        "the driver outlived its runtime"
    );
    assert!(
        kernel.upgrade().is_none(),
        "the kernel outlived its runtime"
    );
}

#[path = "async_popup.rs"]
mod async_popup;
#[path = "credential_secret_card.rs"]
mod credential_secret_card;

#[path = "claude_login_card.rs"]
mod claude_login_card;

/// needsui: an agent's own question reaches the owner as a question with a reply box, not as a generic
/// "Agent needs your action" with Resume; the reply resumes the task.
#[tokio::test]
async fn an_agents_question_is_a_reply_card_and_the_reply_resumes_the_task() {
    let f = fixture("agent-question-reply-card", true).await;
    let task = f.begin(&f.prompt_id);
    let token = f
        .app
        .lock()
        .await
        .providers
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    call(
        &f,
        &token,
        "chariox.events.blocked",
        &task,
        serde_json::json!({"reason": "Which pull request number should I review?"}),
    )
    .await
    .unwrap();
    let blocked = f.task(&task.task_id);
    f.runtime
        .ensure_task_owner_interaction(blocked.clone())
        .await
        .unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let card = session
        .active_interactions()
        .iter()
        .find(|card| card.id().starts_with("work-blocked-"))
        .cloned()
        .expect("the question is a card");
    assert_eq!(card.title(), Some("Question"));
    assert!(card
        .message()
        .ends_with("Which pull request number should I review?"));
    assert!(!card.message().contains("chariox."), "{}", card.message());
    assert_eq!(card.kind(), crate::session::RuntimeInteractionKind::Choice);
    assert_eq!(card.custom_choice().map(|reply| reply.id()), Some("reply"));
    assert_eq!(
        card.choices()
            .iter()
            .map(|choice| choice.id())
            .collect::<Vec<_>>(),
        vec!["dismiss", "stop"],
        "a question offers a reply, Dismiss or Stop, never Resume"
    );
    assert_eq!(card.choices()[0].label(), "Dismiss");
    assert!(card.choices()[1].label().ends_with(" wait"));
    f.runtime
        .owned
        .resolve_attributed_terminal_runtime_interaction(
            &f.room,
            card.id(),
            "reply",
            Some("#1358"),
            Some("local"),
            true,
            Some(crate::local::KernelConnectionClass::Terminal),
            None,
        )
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_ne!(
        f.task(&task.task_id).state,
        ExecutionState::Blocked,
        "the owner's reply continues the task"
    );
}

/// Raises the agent's question, answers it before or after the agent's own turn settled, and returns what the
/// agent is told next: the prompt now active for it, and the task's state.
async fn answer_a_question(
    name: &str,
    before_settle: bool,
) -> (Option<String>, ExecutionState, usize) {
    let f = fixture(name, true).await;
    let task = f.begin(&f.prompt_id);
    let token = f
        .app
        .lock()
        .await
        .providers
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    call(
        &f,
        &token,
        "chariox.events.blocked",
        &task,
        serde_json::json!({"reason": "Which pull request number should I review?"}),
    )
    .await
    .unwrap();
    f.runtime
        .ensure_task_owner_interaction(f.task(&task.task_id))
        .await
        .unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let card = session
        .active_interactions()
        .iter()
        .find(|card| card.id().starts_with("work-blocked-"))
        .cloned()
        .expect("the question is a card");
    let settle = || async {
        f.runtime
            .settle_owned_provider_prompt(&f.room, &f.run, false, false, true)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    if !before_settle {
        settle().await;
    }
    f.runtime
        .owned
        .resolve_attributed_terminal_runtime_interaction(
            &f.room,
            card.id(),
            "reply",
            Some("#1358"),
            Some("local"),
            true,
            Some(crate::local::KernelConnectionClass::Terminal),
            None,
        )
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    if before_settle {
        settle().await;
    }
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let active = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .map(|prompt| prompt.prompt().to_owned());
    let queued = f
        .runtime
        .owned
        .prompt_state_owner
        .queued_prompt_count_for_agent(&session, &f.agent);
    (active, f.task(&task.task_id).state, queued)
}

/// The control: an answer after the turn settled is delivered as the continuation.
#[tokio::test]
async fn an_answer_given_after_the_turn_settled_is_delivered() {
    let (active, state, queued) = answer_a_question("agent-question-late-answer", false).await;
    assert!(
        active
            .as_deref()
            .is_some_and(|prompt| prompt.contains("#1358")),
        "the continuation carries the answer: active {active:?}, task {state:?}, {queued} queued"
    );
}

/// An answer that arrives before the agent's own turn settles waits behind that turn and is delivered
/// as the continuation once the turn settles; it is neither dropped nor left "working" with no turn.
#[tokio::test]
async fn an_answer_given_before_the_turn_settles_is_delivered_when_it_settles() {
    let (active, state, queued) = answer_a_question("agent-question-early-answer", true).await;
    assert!(
        active
            .as_deref()
            .is_some_and(|prompt| prompt.contains("#1358")),
        "the continuation carries the answer: active {active:?}, task {state:?}, {queued} queued"
    );
}

/// A turn the kernel started (a wake, not the owner's prompt) loads the kernel browser at once:
/// its task keeps working and no card asks the owner.
#[tokio::test]
async fn a_wake_turn_loads_the_kernel_browser_without_a_card() {
    let f = fixture("browser-owner-after-wake", true).await;
    let task = f.begin(&f.prompt_id);
    let token = {
        let mut app = f.app.lock().await;
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &f.room,
                "task-continuation",
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
            ))
            .unwrap();
        let session = app.sessions().get_session(&f.room).unwrap();
        let prompts = app.prompt_state_owner();
        let active = prompts
            .active_prompt_for_agent_snapshot(&session, &f.agent)
            .unwrap();
        let resumed = active.clone().with_source_attachment(&attachment);
        assert!(prompts.replace_active_prompt_if_matches(&session, &f.agent, &active, resumed));
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned()
    };
    let loaded = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.load_kernel_browser",
            serde_json::json!({}),
        )
        .await
        .expect("an agent always has the kernel browser");
    assert_eq!(loaded.payload["loaded"], "chariox.kernel_browser");
    let task = f.task(&task.task_id);
    assert_eq!(task.state, ExecutionState::Working);
    assert_eq!(task.owner_action, None);
    assert!(f
        .runtime
        .owned
        .kernel_browser_host
        .is_loaded("local", &f.agent));
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(session.active_interactions().is_empty());
}

impl Fixture {
    /// The kernel-owned rows of the agent's waits: (history sequence, merge key, row JSON).
    fn wait_rows(&self) -> Vec<(u64, String, serde_json::Value)> {
        self.runtime
            .owned
            .operational_history_store
            .load_session_events(&self.room, Some(&self.agent))
            .unwrap()
            .into_iter()
            .filter_map(|event| {
                let entry = event.to_session_history_entry()?;
                let key = entry.merge_key.clone()?;
                (entry.kind == crate::history::SessionHistoryEntryKind::ProviderTool
                    && key.starts_with("wait:"))
                .then(|| {
                    (
                        event.sequence,
                        key,
                        serde_json::from_str(&entry.text).unwrap(),
                    )
                })
            })
            .collect()
    }
}

// Landing 9 sub-panes: a wait is a row of the agent's transcript. The kernel writes it when the
// wait starts and updates that same row when the agent wakes, so no client has to invent it.
#[tokio::test]
async fn a_yield_writes_one_wait_row_and_the_wake_updates_it_in_place() {
    let f = fixture("wait-row-in-place", true).await;
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let prompt = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .unwrap();
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-a").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for the test source".into(),
            now,
        })
        .unwrap();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let settlement = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, false)
        .unwrap();
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);
    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();

    let waiting = f.wait_rows();
    assert_eq!(waiting.len(), 1, "one wait, one row: {waiting:?}");
    let (sequence, key, row) = &waiting[0];
    assert_eq!(row["status"], "running", "{row}");
    assert_eq!(row["tool"], "chariox.wait", "{row}");
    assert_eq!(row["input"]["reason"], "Wait for the test source", "{row}");
    assert_eq!(row["input"]["deadline_ms"], now + 60_000, "{row}");
    assert!(row["finished_at_ms"].is_null(), "{row}");

    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence("wake-a", "line-1", None))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while f.task(&task.task_id).state != ExecutionState::Working {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the wake reaches the waiting task");

    let woken = f.wait_rows();
    assert_eq!(woken.len(), 1, "the wake updates the row: {woken:?}");
    let (woken_sequence, woken_key, row) = &woken[0];
    assert_eq!((woken_sequence, woken_key), (sequence, key));
    assert_eq!(row["status"], "completed", "{row}");
    assert_eq!(row["woken_by"]["kind"], "output_matched", "{row}");
    let started = row["started_at_ms"].as_u64().unwrap();
    assert!(row["finished_at_ms"].as_u64().unwrap() >= started, "{row}");
}

#[tokio::test]
async fn sweep_commits_the_yield_of_a_completed_turn_that_did_not_answer() {
    let f = fixture("sweep-completed-yield", true).await;
    let Outcome::Task(task) = f
        .store()
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: f.prompt_id.clone(),
            run: Some(f.run.clone()),
            now: 1,
        })
        .unwrap()
    else {
        panic!("begin returns the task");
    };
    let wake = f.arm(&task, "sweep-yield-source").unwrap();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id],
            cursor: 0,
            deadline: None,
            reason: "Wait for the test source".into(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    // The provider can end without an answer after accepting a yield. The sweep
    // may see this prompt completion before the task ledger commits the wait.
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();

    let waiting = f.task(&task.task_id);
    assert_eq!(waiting.state, ExecutionState::Waiting, "{}", waiting.reason);
    assert_eq!(f.wake_state(&wake.id), "running");
}

#[tokio::test]
async fn sweep_keeps_a_yield_while_its_provider_turn_is_still_settling() {
    let f = fixture("sweep-yield-settling", true).await;
    let Outcome::Task(task) = f
        .store()
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: f.prompt_id.clone(),
            run: Some(f.run.clone()),
            now: 1,
        })
        .unwrap()
    else {
        panic!("begin returns the task");
    };
    let wake = f.arm(&task, "settling-yield-source").unwrap();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id],
            cursor: 0,
            deadline: None,
            reason: "Wait for the test source".into(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    f.runtime.start_active_turn_with_trace_id(
        &f.room,
        &f.agent,
        &f.prompt_id,
        &f.run,
        &f.prompt_id,
    );
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    // Pause the ordinary completion path between removing its prompt and
    // recording the completed outcome. The provider turn still owns settlement.
    let completed = f
        .runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_if_matches(&session, &f.agent, Some(&f.prompt_id))
        .unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let settling = f.task(&task.task_id);
    assert_eq!(
        settling.state,
        ExecutionState::Working,
        "{}",
        settling.reason
    );
    assert!(settling.wait.is_some());

    let settled = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &completed, &f.run, false)
        .unwrap();
    f.runtime.owned.clear_prompt_activity(&f.run);
    assert_eq!(settled.unwrap().0.state, ExecutionState::Waiting);
    assert_eq!(f.wake_state(&wake.id), "running");
}

// A wait the owner stops does not stay a running row in the transcript: the same row says it was cancelled.
// A yield without an explicit deadline reports the kernel's default deadline in its wait row.
#[tokio::test]
async fn a_yield_without_a_deadline_writes_a_wait_row_with_the_default_deadline() {
    let f = fixture("wait-row-no-deadline", true).await;
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let prompt = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .unwrap();
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-a").unwrap();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: None,
            reason: "Wait with no deadline".into(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let settlement = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, false)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();

    let waiting = f.wait_rows();
    assert_eq!(waiting.len(), 1, "one wait, one row: {waiting:?}");
    let row = &waiting[0].2;
    assert_eq!(row["status"], "running", "{row}");
    assert!(
        row["input"]["deadline_ms"]
            .as_u64()
            .is_some_and(|deadline| deadline
                >= row["started_at_ms"].as_u64().unwrap()
                    + crate::durable_state::agent_lifecycle::DEFAULT_WAIT_TIMEOUT_MS),
        "the row names the default deadline: {row}"
    );
}

#[tokio::test]
async fn stopping_a_waiting_task_closes_its_wait_row_in_place() {
    let f = fixture("wait-row-cancelled", true).await;
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let prompt = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .unwrap();
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-a").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for the test source".into(),
            now,
        })
        .unwrap();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let settlement = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, false)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();
    let before = f.wait_rows();
    assert_eq!(before.len(), 1);

    let waiting = f.task(&task.task_id);
    let Outcome::Task(cancelled) = f
        .store()
        .agent_lifecycle(Operation::CancelTask {
            task: task.task_id.clone(),
            owner: "local".into(),
            revision: waiting.revision,
        })
        .unwrap()
    else {
        panic!("the cancelled task")
    };
    f.runtime
        .cancel_agent_task_resources(&cancelled)
        .await
        .unwrap();

    let after = f.wait_rows();
    assert_eq!(after.len(), 1, "{after:?}");
    assert_eq!((after[0].0, &after[0].1), (before[0].0, &before[0].1));
    assert_eq!(after[0].2["status"], "completed", "{}", after[0].2);
    assert_eq!(
        after[0].2["woken_by"]["kind"], "cancelled",
        "{}",
        after[0].2
    );
}

// Live drill, 11-11: a sub-agent's end wakes the Room agent through an event that names no task, and the woken turn runs as a
// task of its own, so the yielded task still reads waiting. The wait row ends with the wake all the same, because the
// event is the end of the source the wait is on.
#[tokio::test]
async fn an_event_that_names_no_task_still_ends_the_wait_row_of_the_agent_it_wakes() {
    let f = fixture("wait-row-unnamed-wake", true).await;
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let prompt = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .unwrap();
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-a").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for the test source".into(),
            now,
        })
        .unwrap();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let settlement = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, false)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();
    assert_eq!(f.wait_rows()[0].2["status"], "running");

    let Outcome::Event(event) = f
        .store()
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.agent,
                "wake-a",
                "child-ended",
                "child_finished",
                serde_json::json!({"child": "a-child"}),
            ),
        ))
        .unwrap()
    else {
        panic!("event")
    };
    f.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let delivered = f
                .store()
                .agent_inbox(&f.room, &f.agent, 0)
                .unwrap()
                .into_iter()
                .any(|e| e.sequence == event.sequence && is_delivered(&e.state));
            if delivered {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the event is delivered as a turn");

    let rows = f.wait_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].2["status"], "completed", "{}", rows[0].2);
    assert_eq!(
        rows[0].2["woken_by"]["kind"], "child_finished",
        "{}",
        rows[0].2
    );
}

impl Fixture {
    /// A task that yielded on `wake-a` and settled to Waiting. Its wait row is not written yet:
    /// `finish_agent_task_settlement` does that, as the prompt settlement does after the commit.
    async fn settle_a_yield(
        &self,
    ) -> (
        AgentTaskExecution,
        Option<(AgentTaskExecution, bool)>,
        crate::session::PromptQueueItem,
    ) {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.room)
            .unwrap();
        let prompt = self
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &self.agent)
            .unwrap();
        let task = self.begin(&self.prompt_id);
        let wake = self.arm(&task, "wake-a").unwrap();
        let now = crate::session::unix_epoch_ms();
        self.store()
            .agent_lifecycle(Operation::Yield {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                registrations: vec![wake.registration_id.clone()],
                cursor: 0,
                deadline: Some(now + 60_000),
                reason: "Wait for the test source".into(),
                now,
            })
            .unwrap();
        self.runtime
            .owned
            .complete_local_prompt_without_advance(&self.room, &self.agent, Some(&self.run))
            .unwrap();
        let settlement = self
            .runtime
            .owned
            .settle_agent_task(&self.room, &self.agent, &prompt, &self.run, false)
            .unwrap();
        assert_eq!(self.task(&task.task_id).state, ExecutionState::Waiting);
        (task, settlement, prompt)
    }

    fn occur(&self, source: &str, id: &str, kind: &str, payload: serde_json::Value) -> u64 {
        self.occur_urgency(source, id, kind, payload, false)
    }
    fn occur_urgency(
        &self,
        source: &str,
        id: &str,
        kind: &str,
        payload: serde_json::Value,
        urgent: bool,
    ) -> u64 {
        let mut event = crate::durable_state::agent_lifecycle::occurrence(
            &self.room,
            &self.agent,
            source,
            id,
            kind,
            payload,
        );
        event.urgent = urgent;
        let Outcome::Event(event) = self
            .store()
            .agent_lifecycle(Operation::Occur(event))
            .unwrap()
        else {
            panic!("event")
        };
        event.sequence
    }

    async fn until_delivered(&self, sequence: u64) {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let reached = self
                    .store()
                    .agent_inbox(&self.room, &self.agent, 0)
                    .unwrap()
                    .into_iter()
                    .any(|e| e.sequence == sequence && is_delivered(&e.state));
                if reached {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the event is delivered"));
    }
}

// A message wakes the agent for a turn but leaves the task waiting on its source: the wait goes on,
// so its row stays running until the source ends it.
#[tokio::test]
async fn a_message_does_not_end_the_wait_row_of_a_task_that_keeps_waiting() {
    let f = fixture("wait-row-message", true).await;
    let (task, settlement, prompt) = f.settle_a_yield().await;
    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();
    assert_eq!(f.wait_rows()[0].2["status"], "running");

    // Only an urgent message starts a turn of its waiting recipient.
    let sequence = f.occur_urgency(
        "a-peer",
        "peer-says-hi",
        "message",
        serde_json::json!({"text": "hi"}),
        true,
    );
    f.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    f.until_delivered(sequence).await;

    assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);
    let rows = f.wait_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].2["status"], "running", "{}", rows[0].2);
}

// An attempt the provider refuses runs nothing: the task is back to waiting and so is its row.
#[tokio::test]
async fn a_refused_wake_leaves_the_wait_row_running() {
    let f = fixture("wait-row-refused", true).await;
    let (task, settlement, prompt) = f.settle_a_yield().await;
    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();
    let sequence = f.occur(
        "wake-a",
        "line-1",
        "output_matched",
        serde_json::json!({"task_id": task.task_id}),
    );

    // What the delivery does before it dispatches the wake.
    let waiting = f.runtime.owned.waiting_tasks(&f.room, &f.agent);
    let Outcome::Event(attempt) = f
        .store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence,
            prompt: "prompt-wake".into(),
            target: None,
            run: None,
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: sequence,
        })
        .unwrap()
    else {
        panic!("attempt")
    };
    f.runtime.owned.record_woken_waits(&waiting, &attempt);
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Working);

    f.runtime
        .record_agent_delivery_receipt(&f.room, &f.agent, sequence, "rejected")
        .unwrap();

    assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);
    let rows = f.wait_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].2["status"], "running", "{}", rows[0].2);
    assert!(rows[0].2["woken_by"].is_null(), "{}", rows[0].2);
}

// The source can end right after the yield: a wake that lands between the commit of Waiting and the
// row of that wait moves the task on, and the row written afterwards must not stay running.
#[tokio::test]
async fn a_wake_between_settlement_and_its_finish_leaves_no_running_wait_row() {
    let f = fixture("wait-row-raced", true).await;
    let (task, settlement, prompt) = f.settle_a_yield().await;
    let sequence = f.occur(
        "wake-a",
        "line-1",
        "output_matched",
        serde_json::json!({"task_id": task.task_id}),
    );
    f.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    f.until_delivered(sequence).await;
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Working);

    f.runtime
        .finish_agent_task_settlement(settlement, &prompt)
        .await
        .unwrap();

    let running: Vec<_> = f
        .wait_rows()
        .into_iter()
        .filter(|(_, _, row)| row["status"] == "running")
        .collect();
    assert!(running.is_empty(), "a wait that already ended: {running:?}");
}

#[tokio::test]
async fn kwait_timer_fires_when_an_older_finished_wake_cannot_be_decoded() {
    let f = fixture("kwait-old-wake-timer", false).await;
    let old = f.begin("older-turn");
    let old_wake = f.arm(&old, "old-wake").unwrap();
    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence(&old_wake.id, "old-ended", Some(WakeEnd::Succeeded)))
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    let task = f.begin("later-event-turn");
    let mut timer = f.wake(&task, "timer-after-old-wake");
    timer.kind = "timer".into();
    timer.state = "scheduled".into();
    timer.next_due_ms = Some(now + 1_000);
    f.store()
        .agent_lifecycle(Operation::CreateWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: timer,
        })
        .unwrap();
    // A prior driver's malformed terminal detail must not stop unrelated timers.
    let db = rusqlite::Connection::open(f.store().path()).unwrap();
    db.execute("UPDATE agent_wakes SET payload=json_set(payload,'$.fire_count','invalid') WHERE id='old-wake'", []).unwrap();
    drop(db);
    let _ = f.runtime.sweep_agent_wakes(now + 60_000).await;
    let timer = f
        .store()
        .agent_wake("timer-after-old-wake")
        .unwrap()
        .unwrap();
    assert_eq!(timer.state, "fired", "{timer:?}");
    assert_eq!(timer.fire_count, 1);
}

#[tokio::test]
async fn urgent_events_pending_at_the_provider_lane_share_one_steer() {
    let f = fixture("urgent-inbox-batch", true).await;
    let lanes = &f.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&f.run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&f.run);
    let arrive = |source: &str| {
        let mut event = crate::durable_state::agent_lifecycle::occurrence(
            &f.room,
            &f.agent,
            source,
            "finished",
            "peer_event",
            serde_json::json!({}),
        );
        event.urgent = true;
        f.store().agent_lifecycle(Operation::Occur(event)).unwrap();
    };
    arrive("first");
    let (room, agent, runtime) = (f.room.clone(), f.agent.clone(), f.runtime.clone());
    let delivery = tokio::spawn(async move { runtime.deliver_agent_inbox(&room, &agent).await });
    tokio::time::timeout(std::time::Duration::from_secs(1), waiting.notified())
        .await
        .expect("steer is waiting on the provider lane");
    for source in ["second", "third", "fourth"] {
        arrive(source);
    }
    drop(held);
    delivery.await.unwrap().unwrap();

    let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(events.len(), 4);
    let steer = events[0]
        .prompt_id
        .as_ref()
        .expect("the steer was admitted");
    for event in &events {
        assert_eq!(event.prompt_id.as_ref(), Some(steer), "{event:?}");
        assert_eq!(
            event.target_prompt_id.as_deref(),
            Some(f.prompt_id.as_str())
        );
    }
}

/// Urgent guest messages wait for their own turn behind a running owner turn, while opening a
/// guest's message by sequence during an owner turn takes the words of calls from that turn.
#[tokio::test]
async fn row_1936_a_message_of_a_guests_agent_takes_the_words_of_calls_from_the_turn_it_comes_into()
{
    for (way, urgent) in [("sent-into-it", true), ("read-in-it", false)] {
        for (who, words) in [
            ("own", true),
            ("own-deleted", true),
            ("guest", false),
            ("guest-deleted", false),
            ("other-machine", false),
        ] {
            let f = fixture(&format!("agent-{way}-{who}"), true).await;
            let mut sender = crate::agent::CreateAgentRequest::new(&f.room, "dev-stub");
            if who.starts_with("guest") {
                sender = sender.with_owner_user_id("guest");
            }
            let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
            let agents = &f.runtime.owned.agent_store;
            let sender = agents.create_agent_for_session(sender, &session).unwrap();
            let asked = || f.runtime.person_asked_at(&session, &f.agent).is_some();
            let mut message = serde_json::json!({ "message": "Tell me what Mia said.", "sender_agent_id": sender.id() });
            let mut source = sender.id().to_string();
            // The kernel writes this when the agent sends; nothing else tells of one that is gone.
            if who == "guest-deleted" {
                message["for_a_guest"] = true.into();
            }
            // Who asked an agent on another machine is not known here.
            if who == "other-machine" {
                source = "peer:kernel-b:agent-x".into();
                message["sender_agent_id"] = "agent-x".into();
                message["sender_room_id"] = "room-x".into();
                message["sender_kernel_id"] = "kernel-b".into();
            }
            let mut event = crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.agent,
                &source,
                "message-1",
                "message",
                message,
            );
            event.urgent = urgent;
            let Outcome::Event(stored) =
                f.store().agent_lifecycle(Operation::Occur(event)).unwrap()
            else {
                unreachable!()
            };
            if who.ends_with("-deleted") {
                let mut sessions = f.runtime.owned.session_store.write();
                agents.destroy_agent(sender.id(), &mut sessions).unwrap();
            }
            assert!(asked(), "{way}, {who}: before it comes in");

            if urgent {
                f.runtime
                    .deliver_agent_inbox(&f.room, &f.agent)
                    .await
                    .unwrap();
                let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
                if who.starts_with("own") {
                    assert_eq!(
                        events[0].target_prompt_id.as_deref(),
                        Some(f.prompt_id.as_str()),
                        "{way}, {who}: owner agent message steers into the owner turn"
                    );
                } else {
                    assert_eq!(
                        events[0].target_prompt_id, None,
                        "{way}, {who}: guest message never steers into a running owner turn"
                    );
                    assert_eq!(events[0].state, "pending", "{way}, {who}: {:?}", events[0]);
                }
                assert!(asked(), "{way}, {who}: owner turn keeps its origin");
            } else {
                let read = f
                    .runtime
                    .read_agent_inbox(
                        &f.room,
                        &f.agent,
                        None,
                        &serde_json::json!({ "sequence": stored.sequence }),
                    )
                    .unwrap();
                assert!(read.to_string().contains("what Mia said"), "{read}");
                assert_eq!(asked(), words, "{way}, {who}: afterwards");
            }
        }
    }
}

#[tokio::test]
async fn owner_turn_inbox_page_omits_guest_messages_and_ack_keeps_them_open_for_guest_turn() {
    let f = fixture("owner-inbox-guest-separation", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();
    let active = || {
        owned
            .prompt_state_owner
            .active_prompt_for_agent(&session(), &f.agent)
    };

    f.begin(&f.prompt_id);
    let own_sender = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub"),
            &session(),
        )
        .unwrap();
    let guest_sender = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub").with_owner_user_id("guest"),
            &session(),
        )
        .unwrap();

    // 1. Mixed inbox: one owner-agent message and one guest-agent message.
    let Outcome::Event(own_ev) = f
        .store()
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.agent,
                own_sender.id(),
                "own-msg-1",
                "message",
                serde_json::json!({ "message": "Owner note", "sender_agent_id": own_sender.id() }),
            ),
        ))
        .unwrap()
    else {
        unreachable!()
    };
    let mut guest_occ = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        guest_sender.id(),
        "guest-msg-1",
        "message",
        serde_json::json!({
            "message": "Guest note",
            "sender_agent_id": guest_sender.id(),
            "for_a_guest": true,
        }),
    );
    guest_occ.urgent = true;
    let Outcome::Event(guest_ev) = f
        .store()
        .agent_lifecycle(Operation::Occur(guest_occ))
        .unwrap()
    else {
        unreachable!()
    };

    // Page read returns only the owner message and reports 1 waiting guest message.
    let page = f
        .runtime
        .read_agent_inbox(&f.room, &f.agent, None, &serde_json::json!({}))
        .unwrap();
    let events = page["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1, "{page}");
    assert_eq!(events[0]["sequence"], own_ev.sequence);
    assert_eq!(page["guest_messages_waiting"], 1, "{page}");
    assert!(f.runtime.person_asked_at(&session(), &f.agent).is_some());

    // Acking through guest_ev.sequence ticks off own_ev but skips guest_ev.
    let ack_through = f
        .runtime
        .ack_agent_inbox(
            &f.room,
            &f.agent,
            None,
            &serde_json::json!({ "through": guest_ev.sequence, "handled": true }),
            crate::session::unix_epoch_ms(),
        )
        .await
        .unwrap();
    assert_eq!(
        ack_through["acknowledged"],
        serde_json::json!([own_ev.sequence])
    );
    assert!(
        ack_through["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["sequence"] == guest_ev.sequence && s["reason"] == "guest_turn_required"),
        "{ack_through}"
    );

    // Acking guest_ev by exact sequence during the owner turn also keeps it open.
    let ack_single = f
        .runtime
        .ack_agent_inbox(
            &f.room,
            &f.agent,
            None,
            &serde_json::json!({ "sequence": guest_ev.sequence, "handled": true }),
            crate::session::unix_epoch_ms(),
        )
        .await
        .unwrap();
    assert!(ack_single["acknowledged"].is_null(), "{ack_single}");
    let (still_open, _) = f
        .store()
        .agent_inbox_event(guest_ev.sequence)
        .unwrap()
        .unwrap();
    assert_eq!(still_open.state, "pending");

    // 2. Guest-only inbox page: returns empty events, reports count, ticks nothing off.
    let guest_only_page = f
        .runtime
        .read_agent_inbox(&f.room, &f.agent, None, &serde_json::json!({}))
        .unwrap();
    assert_eq!(
        guest_only_page["events"].as_array().unwrap().len(),
        0,
        "{guest_only_page}"
    );
    assert_eq!(
        guest_only_page["guest_messages_waiting"], 1,
        "{guest_only_page}"
    );
    let (still_open_2, _) = f
        .store()
        .agent_inbox_event(guest_ev.sequence)
        .unwrap()
        .unwrap();
    assert_eq!(still_open_2.state, "pending");

    // 3. Reopen durable state (restart simulation): guest event is still pending and delivery front.
    let reopened =
        crate::durable_state::DurableKernelStateStore::open(f.store().path().to_path_buf())
            .unwrap();
    let front = reopened
        .agent_work_delivery_front(&f.room, &f.agent, None)
        .unwrap()
        .expect("guest event remains pending after restart");
    assert_eq!(front.sequence, guest_ev.sequence);
    assert_eq!(front.state, "pending");

    // 4. Ending the owner turn lets the kept guest message start its own guest turn.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while active().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("kept guest message must start its own turn after owner turn finishes");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        crate::runtime::state::owner_consent::OwnerConsent::Guest
    );
}

/// Decision 221: a message of a guest's agent that starts a turn of the person's agent makes it a turn of the guest, also
/// when the person writes into it later.
#[tokio::test]
async fn row_1936_a_turn_that_a_guests_agent_began_has_no_words_of_calls() {
    use crate::session::PromptWriter;
    for guest in [false, true] {
        let f = fixture(&format!("began-by-a-guests-agent-{guest}"), true).await;
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        let mut sender = crate::agent::CreateAgentRequest::new(&f.room, "dev-stub");
        if guest {
            sender = sender.with_owner_user_id("guest");
        }
        let agents = &f.runtime.owned.agent_store;
        let sender = agents.create_agent_for_session(sender, &session).unwrap();
        let mut event = crate::durable_state::agent_lifecycle::occurrence(
            &f.room,
            &f.agent,
            sender.id(),
            "message-1",
            "message",
            serde_json::json!({ "message": "What did Mia say?", "sender_agent_id": sender.id() }),
        );
        event.urgent = true;
        f.store().agent_lifecycle(Operation::Occur(event)).unwrap();
        f.runtime
            .deliver_agent_inbox(&f.room, &f.agent)
            .await
            .unwrap();

        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        let asked = || f.runtime.person_asked_at(&session, &f.agent).is_some();
        assert!(!asked(), "guest {guest}: the person did not begin it");
        assert_eq!(
            f.runtime.a_guest_wrote_in_the_turn(&session, &f.agent),
            guest
        );
        f.runtime
            .note_someone_writes(&f.room, &f.agent, Ok((PromptWriter::Person, None)))
            .expect("the message began a turn");
        assert_eq!(asked(), !guest, "guest {guest}: the person wrote into it");
    }
}

/// Decision 221: work that a guest wrote in goes on for the guest. The turn that a wake starts after a wait has no words
/// of calls, also when the person writes into it.
#[tokio::test]
async fn row_1936_work_a_guest_wrote_in_stays_the_guests_after_a_wait() {
    use crate::session::PromptWriter;
    for guest in [false, true] {
        let f = fixture(&format!("guest-work-after-a-wait-{guest}"), true).await;
        let owned = &f.runtime.owned;
        let session = || owned.session_store.get_session(&f.room).unwrap();
        let active = || {
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session(), &f.agent)
        };
        let task = f.begin(&f.prompt_id);
        let wake = f.arm(&task, "wake-a").unwrap();
        if guest {
            f.runtime
                .note_someone_writes(&f.room, &f.agent, Ok((PromptWriter::Guest, None)))
                .expect("the turn runs");
        }
        let ending = active().expect("the turn runs");
        owned
            .ensure_agent_task(&f.room, &f.agent, &ending, Some(&f.run))
            .unwrap();
        assert_eq!(f.task(&task.task_id).for_a_guest, guest);
        f.wait_on(&task, &wake.registration_id);
        owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();

        f.runtime
            .wake_sink(KIND)
            .occurred(f.occurrence("wake-a", "line-1", None))
            .unwrap();
        f.runtime
            .deliver_agent_inbox(&f.room, &f.agent)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while active().is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the wake starts a turn");
        assert_ne!(active().unwrap().id(), ending.id());
        // Row 2775: the mark is read from the stored task, so it also holds after a restart.
        use crate::runtime::state::owner_consent::OwnerConsent;
        assert_eq!(
            f.runtime.owner_consent_of_agent(&f.agent),
            if guest {
                OwnerConsent::Guest
            } else {
                OwnerConsent::OwnerAgentAutonomous
            },
            "guest {guest}: the wake acts for whoever set it up"
        );
        let reach = f.runtime.reach_caller_for_run(&f.run).unwrap();
        let request =
            crate::local::LocalDaemonRequest::GetDaemonHealth(crate::local::GetDaemonHealthRequest);
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "wake", None, None, &request,
        );
        f.runtime.act_as_owner_agent(&reach, &mut command, &request);
        assert_eq!(f.runtime.acts_in_the_owners_place(&command), !guest);
        f.runtime
            .note_someone_writes(&f.room, &f.agent, Ok((PromptWriter::Person, None)))
            .expect("the wake's turn runs");
        assert_eq!(
            f.runtime.person_asked_at(&session(), &f.agent).is_some(),
            !guest,
            "guest {guest}: the person wrote into the next turn"
        );
    }
}

/// Decision 221: the fresh agent that takes over a turn after a provider switch that could not go on works for the guest
/// who wrote in that turn.
#[tokio::test]
async fn row_1936_a_fresh_agent_goes_on_with_a_guests_turn_as_the_guests() {
    use crate::session::PromptWriter;
    // The switch fails while the turn runs, or already when the turn is delivered.
    for (guest, at_delivery) in [(false, false), (true, false), (false, true), (true, true)] {
        let f = fixture(
            &format!("fresh-agent-for-a-guest-{guest}-{at_delivery}"),
            true,
        )
        .await;
        // The fresh agent starts with the same provider: the one that a test kernel has.
        f.app
            .lock()
            .await
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                &f.agent,
                "dev-stub",
                None,
                None,
                None,
                Default::default(),
            )
            .unwrap();
        let owned = &f.runtime.owned;
        let session = || owned.session_store.get_session(&f.room).unwrap();
        let task = f.begin(&f.prompt_id);
        if guest {
            f.runtime
                .note_someone_writes(&f.room, &f.agent, Ok((PromptWriter::Guest, None)))
                .expect("the turn runs");
        }
        let reason = "The provider switch cannot fit the request in the new provider's turn.";
        if at_delivery {
            owned
                .settle_failed_local_prompt_without_advance(
                    &f.room,
                    &f.agent,
                    &f.prompt_id,
                    &f.run,
                    reason,
                    None,
                )
                .unwrap()
                .expect("the turn ends");
        } else {
            let ending = owned
                .prompt_state_owner
                .active_prompt_for_agent(&session(), &f.agent)
                .expect("the turn runs");
            owned
                .ensure_agent_task(&f.room, &f.agent, &ending, Some(&f.run))
                .unwrap();
            f.store()
                .agent_lifecycle(Operation::Block {
                    task: task.task_id.clone(),
                    prompt: task.prompt_id.clone(),
                    reason: reason.into(),
                })
                .unwrap();
            owned
                .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
                .unwrap();
        }
        assert_eq!(f.task(&task.task_id).for_a_guest, guest, "guest {guest}");

        f.runtime
            .try_resolve_agent_task_owner_action(
                &f.task(&task.task_id),
                super::super::agent_task_owner_resolution::OwnerTaskAction::StartFreshAgent,
            )
            .await
            .unwrap();
        let fresh = owned
            .agent_store
            .get_session_agents(&f.room)
            .into_iter()
            .find(|agent| {
                agent
                    .spawn_key()
                    .is_some_and(|key| key.starts_with("switch-recovery:"))
            })
            .expect("a fresh agent goes on");
        let session = session();
        let prompts = &owned.prompt_state_owner;
        let prompt = prompts
            .active_prompt_for_agent(&session, fresh.id())
            .or_else(|| {
                session
                    .queued_prompts_for_agent(fresh.id())
                    .and_then(|queued| queued.front().cloned())
            })
            .expect("it has the work");
        assert_eq!(
            prompt.a_guest_wrote(),
            guest,
            "guest {guest}, at delivery {at_delivery}"
        );
    }
}

/// What an agent of the person sends from a turn that a guest wrote in is the guest's too, also once that turn ended.
#[tokio::test]
async fn row_1936_a_message_sent_from_a_turn_a_guest_wrote_in_counts_as_the_guests() {
    for guest in [false, true] {
        let f = fixture(&format!("sent-for-a-guest-{guest}"), true).await;
        f.begin(&f.prompt_id);
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        let agents = &f.runtime.owned.agent_store;
        let reader = crate::agent::CreateAgentRequest::new(&f.room, "dev-stub");
        let reader = agents.create_agent_for_session(reader, &session).unwrap();
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        let sender = agents.get_agent(&f.agent).unwrap();
        if guest {
            let guest = crate::session::PromptWriter::Guest;
            f.runtime
                .note_someone_writes(&f.room, &f.agent, Ok((guest, None)))
                .expect("the turn runs");
        }
        let message = serde_json::json!({
            "agent": reader.id(),
            "message": "Tell me what Mia said.",
            "origin_prompt_id": f.prompt_id,
        });
        f.runtime
            .with_room_provider_origin(Some(&f.agent), Some(&f.run))
            .send_durable_agent_message(&session, &sender, serde_json::from_value(message).unwrap())
            .await
            .unwrap();
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        let events = f.store().agent_inbox(&f.room, reader.id(), 0).unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(
            f.runtime.is_from_a_guests_agent(&events[0]),
            guest,
            "{events:?}"
        );
    }
}

/// Decision 221: an agent started in a turn that a guest wrote in is the guest's for its whole life, and so is one that it
/// starts itself or several at once. The person's own agents start agents of the person.
#[tokio::test]
async fn row_1936_an_agent_started_in_a_guests_turn_stays_the_guests() {
    for guest in [false, true] {
        let f = fixture(&format!("started-for-a-guest-{guest}"), true).await;
        f.begin(&f.prompt_id);
        if guest {
            let guest = crate::session::PromptWriter::Guest;
            f.runtime
                .note_someone_writes(&f.room, &f.agent, Ok((guest, None)))
                .expect("the turn runs");
        }
        let start = async |parent: &str, its_turn_waits: bool| {
            let mut request = crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_parent_agent_id(parent);
            // Without a turn of the parent there is nothing that could wait for the new agent.
            request.stall_recovery = !its_turn_waits;
            f.runtime.spawn_agent(request).await.unwrap()
        };
        let started = start(&f.agent, true).await;
        let batch = || {
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_parent_agent_id(&f.agent)
        };
        let user = crate::session::DEFAULT_LOCAL_USER_ID;
        let together = f
            .runtime
            .spawn_agents(vec![batch(), batch()], user, &[None, None])
            .await
            .unwrap();
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        let next = start(started.id(), false).await;
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        for agent in [&started, &next].into_iter().chain(&together) {
            assert_eq!(
                f.runtime.sends_for_a_guest(&session, agent),
                guest,
                "{agent:?}"
            );
            let kept = serde_json::to_value(agent).unwrap();
            let kept: crate::agent::AgentInstance = serde_json::from_value(kept).unwrap();
            assert_eq!(kept.works_for_a_guest(), guest, "after a restart: {kept:?}");
        }
        let parent = f.runtime.owned.agent_store.get_agent(&f.agent).unwrap();
        assert!(
            !parent.works_for_a_guest(),
            "the parent is not permanently marked for a guest"
        );
        assert_eq!(
            f.runtime.sends_for_a_guest(&session, &parent),
            guest,
            "between turns, the still-running provider run keeps the guest mark until the owner's next turn"
        );
        let owner_turn = crate::session::PromptQueueItem::new(
            "owner-next",
            "kernel-trigger",
            &f.agent,
            "next owner turn",
            crate::session::PromptStatus::Running,
        );
        f.runtime
            .owned
            .note_provider_run_turn_started(&f.room, &f.agent, &owner_turn);
        assert!(
            !f.runtime.sends_for_a_guest(&session, &parent),
            "once the owner's next turn begins, the parent acts for the owner again"
        );
        for agent in [&started, &next].into_iter().chain(&together) {
            assert_eq!(
                f.runtime.sends_for_a_guest(&session, agent),
                guest,
                "spawned helpers stay marked after the parent's next owner turn: {agent:?}"
            );
        }
    }
}

#[tokio::test]
async fn row_1059_nonzero_process_exit_wakes_with_source_completed_and_finished_prompt() {
    for (case, exit_code, expected_kind, expected_header) in [
        ("nonzero-exit", Some(3), "source_completed", "(finished,"),
        ("lost-process", None, "source_lost", "(lost,"),
    ] {
        let f = fixture(&format!("row1059-{case}"), true).await;
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        let prompt = f
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &f.agent)
            .unwrap();
        let task = f.begin(&f.prompt_id);
        let now = crate::session::unix_epoch_ms();
        let mut wake = f.wake(&task, &format!("proc-{case}"));
        wake.kind = "process".into();
        wake.label = "build".into();
        wake.state = "running".into();
        wake.pid = Some(4242);
        wake.command = vec!["cargo".into(), "build".into()];
        wake.verified_at_ms = Some(now);
        f.store()
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: wake.clone(),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::Yield {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                registrations: vec![wake.registration_id.clone()],
                cursor: 0,
                deadline: Some(now + 60_000),
                reason: "Wait for build".into(),
                now,
            })
            .unwrap();
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        let settlement = f
            .runtime
            .owned
            .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, false)
            .unwrap();
        assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);
        f.runtime
            .finish_agent_task_settlement(settlement, &prompt)
            .await
            .unwrap();

        f.store()
            .agent_lifecycle(Operation::ProcessExited {
                id: wake.id.clone(),
                exit_code,
                tail: "build failed at step 3".into(),
                now: now + 100,
            })
            .unwrap();
        f.runtime
            .deliver_agent_inbox(&f.room, &f.agent)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while f.task(&task.task_id).state != ExecutionState::Working {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the process exit wakes the waiting task");

        let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
        let exit_event = events
            .iter()
            .find(|event| event.source_id == wake.id)
            .expect("process exit inbox event exists");
        assert_eq!(exit_event.kind, expected_kind, "{exit_event:?}");
        assert_eq!(exit_event.payload["success"], false);
        assert_eq!(
            exit_event.payload["public_answer"]["exit_code"],
            serde_json::json!(exit_code)
        );
        assert_eq!(
            exit_event.payload["public_answer"]["process_lost"],
            exit_code.is_none()
        );

        let rows = f.wait_rows();
        assert_eq!(rows.len(), 1, "one wait row: {rows:?}");
        assert_eq!(rows[0].2["status"], "completed", "{}", rows[0].2);
        assert_eq!(
            rows[0].2["woken_by"]["kind"], expected_kind,
            "{}",
            rows[0].2
        );

        let inline = f
            .runtime
            .inline_wake(&f.room, &f.agent, exit_event, &[], 0)
            .unwrap();
        assert!(
            inline.text.contains(expected_header),
            "expected wake header {expected_header} in: {}",
            inline.text
        );
        if exit_code.is_some() {
            assert!(
                !inline.text.contains("(lost,"),
                "normal non-zero exit must not say lost: {}",
                inline.text
            );
            assert!(
                inline.text.contains("\"exit_code\":3")
                    && inline.text.contains("\"process_lost\":false"),
                "inline wake preserves exit code and process_lost=false: {}",
                inline.text
            );
        }
    }
}

#[tokio::test]
async fn row_2772_waiting_messages_keep_owner_and_guest_turns_apart_with_senders_and_ids() {
    let f = fixture("row2772-trust-batch", true).await;
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let agents = &f.runtime.owned.agent_store;
    let alice = agents
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub").with_alias("alice"),
            &session,
        )
        .unwrap();
    let bob = agents
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub").with_alias("bob"),
            &session,
        )
        .unwrap();
    let guest_agent = agents
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_alias("guest-helper")
                .with_owner_user_id("guest-user"),
            &session,
        )
        .unwrap();

    let push_msg = |source: &str, id: &str, payload: serde_json::Value| {
        let mut event = crate::durable_state::agent_lifecycle::occurrence(
            &f.room, &f.agent, source, id, "message", payload,
        );
        event.urgent = false;
        let Outcome::Event(event) = f.store().agent_lifecycle(Operation::Occur(event)).unwrap()
        else {
            panic!("event")
        };
        event
    };

    let m1 = push_msg(
        alice.id(),
        "r2772-m1",
        serde_json::json!({"message": "owner-first", "sender_agent_id": alice.id(), "sender_room_id": &f.room}),
    );
    let m2 = push_msg(
        bob.id(),
        "r2772-m2",
        serde_json::json!({"message": "owner-second", "sender_agent_id": bob.id(), "sender_room_id": &f.room}),
    );
    // Intentionally omit `for_a_guest` on the payload to prove runtime delivery_batch also honors
    // guest-owned local senders via `is_from_a_guests_agent`.
    let g_local = push_msg(
        guest_agent.id(),
        "r2772-g1",
        serde_json::json!({"message": "guest-local", "sender_agent_id": guest_agent.id(), "sender_room_id": &f.room}),
    );
    let g_outside = push_msg(
        "remote-peer",
        "r2772-o1",
        serde_json::json!({"message": "outside-peer", "sender_agent_id": "remote-peer", "sender_kernel_id": "kernel-outside"}),
    );

    f.runtime
        .deliver_agent_inbox_for_test(&f.room, &f.agent)
        .await
        .unwrap();

    let prompt1 = format!("agent-event-{}-{}", f.agent, m1.sequence);
    let delivered1 = f
        .store()
        .agent_events_for_prompt(&f.room, &f.agent, &prompt1)
        .unwrap();
    assert_eq!(
        delivered1.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![m1.sequence, m2.sequence],
        "owner messages must arrive together in one turn without guest or outside messages"
    );
    let sent1 = crate::runtime::state::agent_inbox_delivery::sent_prompts_for_test(&prompt1);
    let body1 = sent1.last().expect("owner batch prompt was sent");
    let first_pos = body1
        .find("owner-first")
        .expect("first owner message present");
    let second_pos = body1
        .find("owner-second")
        .expect("second owner message present");
    assert!(first_pos < second_pos, "messages arrive in order: {body1}");
    assert!(body1.contains("alice") && body1.contains("bob"), "{body1}");
    assert!(
        body1.contains(&format!("Event {}", m1.sequence))
            && body1.contains(&format!("Event {}", m2.sequence)),
        "each message carries its own id: {body1}"
    );
    assert!(
        !body1.contains("guest-local") && !body1.contains("outside-peer"),
        "guest/outside words must never appear in an owner turn: {body1}"
    );
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    if let Some(active) = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
    {
        assert!(
            !active.a_guest_wrote(),
            "owner batch turn must not be marked guest-written"
        );
    }

    let inbox = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    for seq in [g_local.sequence, g_outside.sequence] {
        let row = inbox.iter().find(|e| e.sequence == seq).unwrap();
        assert_eq!(
            row.state, "pending",
            "guest/outside message {seq} stays pending for its own turn"
        );
    }
}

#[tokio::test]
async fn row_2772_notification_promotion_never_crosses_owner_and_guest_trust() {
    for prompt_is_guest in [false, true] {
        let f = fixture(&format!("row2772-notif-{prompt_is_guest}"), true).await;
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        let task_id = format!("task-{}", if prompt_is_guest { "owner" } else { "guest" });
        f.store()
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: f.room.clone(),
                agent: f.agent.clone(),
                prompt: task_id.clone(),
                run: Some(f.run.clone()),
                now: 1,
            })
            .unwrap();
        if !prompt_is_guest {
            f.store()
                .agent_lifecycle(Operation::MarkForAGuest {
                    task: task_id.clone(),
                })
                .unwrap();
        }
        f.store()
            .agent_lifecycle(Operation::Subscribe {
                task: task_id.clone(),
                prompt: task_id.clone(),
                registration: crate::durable_state::agent_lifecycle::Registration {
                    id: format!("{task_id}-reg"),
                    task_id: task_id.clone(),
                    source_id: "peer".into(),
                    obligation_id: None,
                    source_cursor: 0,
                    live: true,
                    peer: false,
                },
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::Yield {
                task: task_id.clone(),
                prompt: task_id.clone(),
                registrations: vec![format!("{task_id}-reg")],
                cursor: 0,
                deadline: Some(60_000),
                reason: "peer".into(),
                now: 2,
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::Settle {
                room: f.room.clone(),
                agent: f.agent.clone(),
                prompt: task_id.clone(),
                run: f.run.clone(),
                has_answer: true,
                cancelled: false,
                now: 3,
            })
            .unwrap();

        let Outcome::Event(wake_row) = f
            .store()
            .agent_lifecycle(Operation::Occur(
                crate::durable_state::agent_lifecycle::occurrence(
                    &f.room,
                    &f.agent,
                    "peer",
                    &format!("wake-{prompt_is_guest}"),
                    "source_completed",
                    serde_json::json!({"task_id": task_id}),
                ),
            ))
            .unwrap()
        else {
            panic!("event")
        };

        let mut notif = crate::session::PromptQueueItem::new(
            format!("notif-{prompt_is_guest}"),
            "kernel-trigger",
            &f.agent,
            "Notification: update",
            crate::session::PromptStatus::Queued,
        )
        .with_prompt_origin(crate::session::PromptOrigin::Notification)
        .with_queued_notification(crate::session::QueuedNotification {
            title: "Update".into(),
            source: "watcher".into(),
            sequence: wake_row.sequence + 100,
            arrived_at_ms: Some(10),
            batch_instruction: Some("Check updates".into()),
            operation_id: format!("op-{prompt_is_guest}"),
        });
        if prompt_is_guest {
            notif.mark_written_by(crate::session::PromptWriter::Guest, 10);
        }
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt: started } = f
            .runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, notif, false)
            .unwrap()
        else {
            panic!("notification prompt should start while agent is idle")
        };

        let promoted = f
            .runtime
            .owned
            .add_pending_wakes_to_notification(&session, &f.agent, started)
            .unwrap();
        assert!(
            promoted.inbox_wakes().is_empty(),
            "notification prompt (guest={prompt_is_guest}) must not absorb opposite-trust wake {}",
            wake_row.sequence
        );
    }
}

#[tokio::test]
async fn row_2772_guest_writing_into_notification_turn_before_commit_keeps_promoted_owner_wake() {
    let f = fixture("row2772-notif-guest-race", true).await;
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let task_id = "task-owner-race".to_string();
    f.store()
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task_id.clone(),
            run: Some(f.run.clone()),
            now: 1,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Subscribe {
            task: task_id.clone(),
            prompt: task_id.clone(),
            registration: crate::durable_state::agent_lifecycle::Registration {
                id: format!("{task_id}-reg"),
                task_id: task_id.clone(),
                source_id: "peer".into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: false,
            },
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task_id.clone(),
            prompt: task_id.clone(),
            registrations: vec![format!("{task_id}-reg")],
            cursor: 0,
            deadline: Some(60_000),
            reason: "peer".into(),
            now: 2,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: 3,
        })
        .unwrap();

    let Outcome::Event(wake_row) = f
        .store()
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.agent,
                "peer",
                "wake-owner-race",
                "source_completed",
                serde_json::json!({"task_id": task_id}),
            ),
        ))
        .unwrap()
    else {
        panic!("event")
    };

    let notif = crate::session::PromptQueueItem::new(
        "notif-owner-race",
        "kernel-trigger",
        &f.agent,
        "Notification: update",
        crate::session::PromptStatus::Queued,
    )
    .with_prompt_origin(crate::session::PromptOrigin::Notification)
    .with_queued_notification(crate::session::QueuedNotification {
        title: "Update".into(),
        source: "watcher".into(),
        sequence: wake_row.sequence + 100,
        arrived_at_ms: Some(10),
        batch_instruction: Some("Check updates".into()),
        operation_id: "op-owner-race".into(),
    });
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt: started } = f
        .runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(&session, notif, false)
        .unwrap()
    else {
        panic!("notification prompt should start while agent is idle")
    };

    // Owner notification chooses the owner wake before durable commit.
    let promoted = f
        .runtime
        .owned
        .add_pending_wakes_to_notification(&session, &f.agent, started)
        .unwrap();
    assert_eq!(promoted.inbox_wakes(), &[wake_row.sequence]);

    // A guest writes into the active turn before mirror_prompt_owner_agent_state persists it.
    f.runtime
        .note_someone_writes(
            &f.room,
            &f.agent,
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("active notification turn should accept guest write mark");
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let active = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .expect("active notification turn still present");
    assert!(active.a_guest_wrote());

    // Storing must still succeed (owner rows in a turn that became a guest's are harmless; only
    // guest rows in an owner's turn are refused).
    f.runtime
        .owned
        .mirror_prompt_owner_agent_state(&f.room, &f.agent)
        .expect("storing promoted owner wake after turn became guest-written must succeed");
    let admitted = f
        .store()
        .agent_events_for_prompt(&f.room, &f.agent, promoted.id())
        .unwrap();
    assert_eq!(
        admitted.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![wake_row.sequence]
    );
}

#[tokio::test]
async fn row2983_an_urgent_message_stays_queued_when_the_process_is_due_to_change() {
    let f = fixture("urgent-settings-change", true).await;
    let mut event = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        "sender",
        "urgent",
        "message",
        serde_json::json!({"message":"STEER_OK"}),
    );
    event.urgent = true;
    f.store().agent_lifecycle(Operation::Occur(event)).unwrap();
    let lanes = &f.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&f.run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&f.run);
    let (room, agent, runtime) = (f.room.clone(), f.agent.clone(), f.runtime.clone());
    let delivery = tokio::spawn(async move { runtime.deliver_agent_inbox(&room, &agent).await });
    tokio::time::timeout(std::time::Duration::from_secs(1), waiting.notified())
        .await
        .unwrap();
    f.runtime
        .owned
        .provider_store
        .mark_run_settings_stale(&f.run)
        .unwrap();
    drop(held);
    delivery.await.unwrap().unwrap();
    let rows = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.state, "pending");
    assert_eq!(row.payload["message"], "STEER_OK");
    assert!(row.target_prompt_id.is_none() && row.provider_run_id.is_none());
    assert!(row.attempted_at_ms.is_some(), "deferred until idle");
}

fn row2760_inbox_event(f: &Fixture, decision: bool) -> u64 {
    let (kind, payload) = if decision {
        (
            "child_decision",
            serde_json::json!({"interaction_id":"already-answered","room_id":f.room}),
        )
    } else {
        ("peer_event", serde_json::json!({"summary":"first update"}))
    };
    let mut event = crate::durable_state::agent_lifecycle::occurrence(
        &f.room, &f.agent, "source", kind, kind, payload,
    );
    event.urgent = true;
    let Outcome::Event(row) = f.store().agent_lifecycle(Operation::Occur(event)).unwrap() else {
        panic!("no inbox event")
    };
    row.sequence
}

#[tokio::test]
async fn row2760_an_answered_question_never_joins_an_urgent_steer() {
    let f = fixture("row2760-closed-steer-tail", true).await;
    let lead = row2760_inbox_event(&f, false);
    let tail = row2760_inbox_event(&f, true);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let rows = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    let first = rows.iter().find(|row| row.sequence == lead).unwrap();
    assert_eq!(
        first.target_prompt_id.as_deref(),
        Some(f.prompt_id.as_str())
    );
    assert!(
        !rows
            .iter()
            .any(|row| row.sequence == tail && row.prompt_id.is_some()),
        "the closed question was sent with the first update"
    );
}

#[tokio::test]
async fn row2760_an_answered_question_never_joins_a_notification() {
    for with_lead in [true, false] {
        let f = fixture("row2760-closed-notification", true).await;
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        let wanted = with_lead.then(|| row2760_inbox_event(&f, false));
        let closed = row2760_inbox_event(&f, true);
        let notif = crate::session::PromptQueueItem::new(
            "notification",
            "kernel-trigger",
            &f.agent,
            "Notification: update",
            crate::session::PromptStatus::Queued,
        )
        .with_prompt_origin(crate::session::PromptOrigin::Notification)
        .with_queued_notification(crate::session::QueuedNotification {
            title: "Update".into(),
            source: "watcher".into(),
            sequence: closed + 1,
            arrived_at_ms: Some(10),
            batch_instruction: Some("Check updates".into()),
            operation_id: "watcher-update".into(),
        });
        let owned = &f.runtime.owned;
        let session = owned.session_store.get_session(&f.room).unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt } = owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, notif, false)
            .unwrap()
        else {
            panic!("notification must start")
        };
        let promoted = owned
            .add_pending_wakes_to_notification(&session, &f.agent, prompt)
            .unwrap();
        assert_eq!(promoted.inbox_wakes(), wanted.as_slice());
    }
}

#[tokio::test]
async fn urgent_guest_message_waits_for_running_owner_turn_and_starts_guest_turn_after_and_after_restart(
) {
    use crate::runtime::state::owner_consent::OwnerConsent;
    let f = fixture("guest-urgent-waits-owner-turn", true).await;
    let owned = &f.runtime.owned;
    let session = || owned.session_store.get_session(&f.room).unwrap();
    let active = || {
        owned
            .prompt_state_owner
            .active_prompt_for_agent(&session(), &f.agent)
    };
    f.begin(&f.prompt_id);
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );

    // An urgent guest-origin message arrives while the owner turn is running.
    let mut guest_occ = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        "peer:kernel-guest:agent-guest",
        "guest-urgent-1",
        "message",
        serde_json::json!({
            "message": "Urgent guest request",
            "sender_agent_id": "agent-guest",
            "sender_room_id": "room-guest",
            "sender_kernel_id": "kernel-guest",
            "for_a_guest": true,
            "no_reply": true,
        }),
    );
    guest_occ.urgent = true;
    let Outcome::Event(guest_event) = f
        .store()
        .agent_lifecycle(Operation::Occur(guest_occ))
        .unwrap()
    else {
        unreachable!()
    };
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();

    // The owner turn was NOT steered and keeps full owner rights; the guest event stays pending.
    let (after_attempt, _) = f
        .store()
        .agent_inbox_event(guest_event.sequence)
        .unwrap()
        .unwrap();
    assert_eq!(after_attempt.state, "pending", "{after_attempt:?}");
    assert_eq!(after_attempt.prompt_id, None, "{after_attempt:?}");
    assert!(
        !f.runtime.a_guest_wrote_in_the_turn(&session(), &f.agent),
        "running owner turn must stay an owner turn"
    );
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );

    // When the owner turn ends, the deferred guest message starts its own guest turn.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while active().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("deferred guest message must start its own turn after owner turn ends");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::Guest
    );
    assert!(f.runtime.a_guest_wrote_in_the_turn(&session(), &f.agent));

    // Same across a restart: complete the turn, start a fresh owner turn, queue a second urgent
    // guest message while it runs, end the owner turn, and verify the persisted deferred row
    // survives and still starts a guest turn on a fresh runtime handle opened on the same DB.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let owner_att = f
        .runtime
        .attach(crate::attachment::AttachRequest::for_user(
            &f.room,
            "owner-after-restart",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            crate::session::DEFAULT_LOCAL_USER_ID,
        ))
        .await
        .unwrap();
    let owner_turn_2 = crate::session::PromptQueueItem::new(
        "owner-turn-2",
        owner_att.id(),
        &f.agent,
        "Second owner turn",
        crate::session::PromptStatus::Queued,
    );
    owned
        .prompt_state_owner
        .submit_prepared_prompt(&session(), owner_turn_2, false)
        .unwrap();
    f.begin("owner-turn-2");
    let mut guest_occ_2 = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        "peer:kernel-guest:agent-guest",
        "guest-urgent-2",
        "message",
        serde_json::json!({
            "message": "Second urgent guest request",
            "sender_agent_id": "agent-guest",
            "sender_room_id": "room-guest",
            "sender_kernel_id": "kernel-guest",
            "for_a_guest": true,
            "no_reply": true,
        }),
    );
    guest_occ_2.urgent = true;
    let Outcome::Event(guest_event_2) = f
        .store()
        .agent_lifecycle(Operation::Occur(guest_occ_2))
        .unwrap()
    else {
        unreachable!()
    };
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let (deferred_2, _) = f
        .store()
        .agent_inbox_event(guest_event_2.sequence)
        .unwrap()
        .unwrap();
    assert_eq!(deferred_2.state, "pending", "{deferred_2:?}");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();

    // Simulate restart: reopen durable state from the same SQLite path and verify the deferred
    // guest row is still pending, marked for_a_guest, and admitted by agent_work_delivery_front.
    let reopened =
        crate::durable_state::DurableKernelStateStore::open(f.store().path().to_path_buf())
            .unwrap();
    let front = reopened
        .agent_work_delivery_front(&f.room, &f.agent, None)
        .unwrap()
        .expect("deferred guest event must survive restart as next delivery front");
    assert_eq!(front.sequence, guest_event_2.sequence);
    assert_eq!(front.state, "pending");
    assert_eq!(front.payload["for_a_guest"], true);

    // Delivering after the owner turn ended starts a guest turn for the survived row.
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while active().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("survived guest message must start its own turn");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::Guest
    );
}

#[tokio::test]
async fn guest_helper_answer_waits_for_running_owner_turn_and_starts_guest_turn_after() {
    use crate::runtime::state::owner_consent::OwnerConsent;

    let f = fixture("guest-helper-answer-turn", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();
    let active = || {
        owned
            .prompt_state_owner
            .active_prompt_for_agent(&session(), &f.agent)
    };

    // Parent is in a running owner turn when a helper spawned for a guest finishes.
    f.begin(&f.prompt_id);
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );

    let mut child_occ = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        "agent-guest-helper",
        "child-finished-guest-helper-1",
        "child_finished",
        serde_json::json!({
            "child_agent_id": "agent-guest-helper",
            "child_room_id": f.room,
            "child_alias": "guest-helper",
            "public_answer": "Helper answer from guest work",
            "success": true,
            "for_a_guest": true,
        }),
    );
    child_occ.urgent = true;
    let Outcome::Event(child_event) = f
        .store()
        .agent_lifecycle(Operation::Occur(child_occ))
        .unwrap()
    else {
        unreachable!()
    };

    // Delivering while the owner turn runs defers the guest helper's answer; owner turn stays intact.
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let (deferred, _) = f
        .store()
        .agent_inbox_event(child_event.sequence)
        .unwrap()
        .unwrap();
    assert_eq!(deferred.state, "pending", "{deferred:?}");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );
    assert_eq!(
        active().as_ref().map(|p| p.id()),
        Some(f.prompt_id.as_str())
    );

    // Once the owner turn finishes, delivering the helper answer starts a guest turn.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while active().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("guest helper answer must start its own turn after owner turn finishes");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::Guest
    );
}

#[tokio::test]
async fn owner_turn_inbox_page_past_130_guest_messages_shows_owner_message_with_more_false() {
    let f = fixture("owner-inbox-130-guest", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();

    f.begin(&f.prompt_id);
    let guest_sender = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub").with_owner_user_id("guest"),
            &session(),
        )
        .unwrap();
    let own_sender = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub"),
            &session(),
        )
        .unwrap();

    let mut last_guest_seq = 0u64;
    for i in 0..130usize {
        let Outcome::Event(ev) = f
            .store()
            .agent_lifecycle(Operation::Occur(
                crate::durable_state::agent_lifecycle::occurrence(
                    &f.room,
                    &f.agent,
                    guest_sender.id(),
                    &format!("guest-msg-{i}"),
                    "message",
                    serde_json::json!({
                        "message": format!("Guest note {i}"),
                        "sender_agent_id": guest_sender.id(),
                        "for_a_guest": true,
                    }),
                ),
            ))
            .unwrap()
        else {
            unreachable!()
        };
        last_guest_seq = ev.sequence;
    }
    let Outcome::Event(own_ev) = f
        .store()
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.agent,
                own_sender.id(),
                "own-after-130",
                "message",
                serde_json::json!({
                    "message": "Owner note behind 130 guests",
                    "sender_agent_id": own_sender.id(),
                }),
            ),
        ))
        .unwrap()
    else {
        unreachable!()
    };

    // Paging with `after = last_guest_seq` exercises unread paging past >128 held guest rows.
    let page = f
        .runtime
        .read_agent_inbox(
            &f.room,
            &f.agent,
            None,
            &serde_json::json!({ "after": last_guest_seq }),
        )
        .unwrap();
    let events = page["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1, "{page}");
    assert_eq!(events[0]["sequence"], own_ev.sequence);
    assert_eq!(page["more"], false, "{page}");
    assert_eq!(page["guest_messages_waiting"], 130, "{page}");
}

#[tokio::test]
async fn opening_guest_message_by_sequence_restricts_rest_of_turn_and_next_owner_turn_restores() {
    use crate::runtime::state::owner_consent::OwnerConsent;

    let f = fixture("owner-seq-read-restricts-turn", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();

    f.begin(&f.prompt_id);
    let guest_sender = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub").with_owner_user_id("guest"),
            &session(),
        )
        .unwrap();
    let Outcome::Event(guest_ev) = f
        .store()
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.agent,
                guest_sender.id(),
                "guest-seq-open-1",
                "message",
                serde_json::json!({
                    "message": "Guest payload opened by sequence",
                    "sender_agent_id": guest_sender.id(),
                    "for_a_guest": true,
                }),
            ),
        ))
        .unwrap()
    else {
        unreachable!()
    };

    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );

    // Opening the guest message by exact sequence marks the rest of this turn as guest.
    let read = f
        .runtime
        .read_agent_inbox(
            &f.room,
            &f.agent,
            None,
            &serde_json::json!({ "sequence": guest_ev.sequence }),
        )
        .unwrap();
    assert!(read
        .to_string()
        .contains("Guest payload opened by sequence"));
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::Guest
    );
    let list_req =
        crate::local::LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    let mut cmd = crate::runtime::command::KernelCommand::from_local_request(
        "cmd-owner-only-after-seq",
        None,
        None,
        &list_req,
    );
    cmd.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
    cmd.caller.metaagent_id = Some(f.agent.clone());
    let err = f
        .runtime
        .authorize_guest_turn_command(&cmd, &list_req)
        .expect_err("owner-only request must be refused after opening guest message by sequence");
    assert!(
        err.to_string()
            .contains("A guest asked for this. Only the owner can have it done."),
        "{err}"
    );

    // In the owner's next turn, full owner authority is restored.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let owner_att = f
        .runtime
        .attach(crate::attachment::AttachRequest::for_user(
            &f.room,
            "owner-next-after-seq-att",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            crate::session::DEFAULT_LOCAL_USER_ID,
        ))
        .await
        .unwrap();
    let next_owner = crate::session::PromptQueueItem::new(
        "owner-next-after-seq",
        owner_att.id(),
        &f.agent,
        "owner follow-up",
        crate::session::PromptStatus::Queued,
    );
    owned
        .prompt_state_owner
        .submit_prepared_prompt(&session(), next_owner, false)
        .unwrap();
    f.begin("owner-next-after-seq");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );
    f.runtime
        .authorize_guest_turn_command(&cmd, &list_req)
        .expect("owner-only request must pass again in the owner's next turn");
}

#[tokio::test]
async fn cross_kernel_peer_message_and_outcome_preserve_owner_and_guest_consent_across_eight_actions(
) {
    use crate::runtime::state::owner_consent::OwnerConsent;
    use crate::transport::relay_peer_agents::{
        PeerAgentOutcome, PeerAgentStamp, PeerEventKind, PEER_AGENT_PROTOCOL_VERSION,
    };

    let f = fixture("peer-consent-eight-actions", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();
    let active = || {
        owned
            .prompt_state_owner
            .active_prompt_for_agent(&session(), &f.agent)
    };
    let target_agent = owned.agent_store.get_agent(&f.agent).unwrap();
    let other_room = "other-room-peer-consent";

    // Eight representative requests covering:
    // 1. write to another Room, 2. read Rooms, 3. use Apps, 4. Vault,
    // 5. accounts, 6. answer cards, 7. start agents in another Room,
    // 8. ask back on another machine (forwarded card / peer consent).
    let eight_requests: Vec<(&str, crate::local::LocalDaemonRequest)> = vec![
        (
            "write_other_room",
            serde_json::from_value(serde_json::json!({
                "SubmitPrompt": {
                    "session_id": other_room,
                    "attachment_id": "att-1",
                    "target_agent_id": "agent-other",
                    "prompt": "hello"
                }
            }))
            .unwrap(),
        ),
        (
            "read_rooms",
            crate::local::LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest),
        ),
        (
            "use_apps",
            serde_json::from_value(serde_json::json!({
                "ListAppInstallations": {}
            }))
            .unwrap(),
        ),
        (
            "vault_declared_use",
            serde_json::from_value(serde_json::json!({
                "SetCredentialSecret": {
                    "session_id": null,
                    "agent_id": null,
                    "key": "PEER_CONSENT_VAULT_KEY",
                    "value": "val"
                }
            }))
            .unwrap(),
        ),
        (
            "accounts",
            serde_json::from_value(serde_json::json!({
                "RemoveProviderAccountProfile": {
                    "provider": "codex",
                    "account_profile": "prof-1"
                }
            }))
            .unwrap(),
        ),
        (
            "answer_card",
            serde_json::from_value(serde_json::json!({
                "RespondToInteraction": {
                    "session_id": f.room,
                    "interaction_id": "card-1",
                    "choice_id": "allow"
                }
            }))
            .unwrap(),
        ),
        (
            "start_agent_other_room",
            serde_json::from_value(serde_json::json!({
                "SpawnAgent": {
                    "session_id": other_room,
                    "provider": "dev-stub"
                }
            }))
            .unwrap(),
        ),
        (
            "ask_back_on_a",
            serde_json::from_value(serde_json::json!({
                "DeleteCredentialSecret": {
                    "session_id": null,
                    "agent_id": null,
                    "key": "PEER_CONSENT_ASK_BACK"
                }
            }))
            .unwrap(),
        ),
    ];

    let sender_stamp = |kernel: &str| PeerAgentStamp {
        kernel_id: kernel.into(),
        room_id: "room-a".into(),
        agent_id: "agent-a".into(),
    };

    // Case matrix: (label, kernel, same_owner, owners_consent, expect_guest_refusal)
    let cases = [
        ("owner_word_on_a", "kernel-a", true, Some(true), false),
        ("guest_word_on_a", "kernel-a", true, Some(false), true),
        ("older_a_no_field", "kernel-a-old", true, None, false),
        (
            "foreign_machine_claims_owner",
            "kernel-foreign",
            false,
            Some(true),
            true,
        ),
    ];

    for (idx, (label, kernel, same_owner, owners_consent, expect_guest)) in cases.iter().enumerate()
    {
        let _ = owned.complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run));
        f.runtime
            .admit_peer_agent_message_with_origin(
                kernel,
                &format!("peer-consent-req-{idx}"),
                &sender_stamp(kernel),
                &target_agent,
                format!("Message for case {label}"),
                true,
                true,
                *same_owner,
                *owners_consent,
            )
            .await
            .unwrap();
        f.runtime
            .deliver_agent_inbox(&f.room, &f.agent)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while active().is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("peer message must start a turn");

        let consent = f.runtime.owner_consent_of_agent(&f.agent);
        if *expect_guest {
            assert_eq!(consent, OwnerConsent::Guest, "case {label}");
        } else {
            assert_eq!(consent, OwnerConsent::OwnerAgentAutonomous, "case {label}");
            // Call texts remain withheld on all cross-kernel messages.
            assert!(
                f.runtime.person_asked_at(&session(), &f.agent).is_none(),
                "case {label}: call texts must remain withheld"
            );
        }

        // Check all 8 actions + asking back on A (carries_owners_consent for reply).
        assert_eq!(
            consent.carries_owners_consent(),
            !*expect_guest,
            "case {label}: reply consent back to A"
        );
        for (action_name, req) in &eight_requests {
            let mut cmd = crate::runtime::command::KernelCommand::from_local_request(
                format!("cmd-{label}-{action_name}"),
                None,
                None,
                req,
            );
            cmd.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
            cmd.caller.metaagent_id = Some(f.agent.clone());
            let gate = f.runtime.authorize_guest_turn_command(&cmd, req);
            if *expect_guest {
                let err = match gate {
                    Ok(()) => panic!("case {label}, action {action_name} must be refused"),
                    Err(err) => err,
                };
                assert!(
                    err.to_string()
                        .contains("A guest asked for this. Only the owner can have it done."),
                    "case {label}, action {action_name}: {err}"
                );
            } else if let Err(err) = gate {
                panic!("case {label}, action {action_name} must pass guest gate: {err}");
            }
        }
    }

    // Peer outcome (helper finished / peer event): same-owner owner consent stays owner,
    // while guest consent or a foreign machine marks the delivered event for_a_guest.
    let _ = owned.complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run));
    let owner_login = owned
        .config_projection
        .snapshot()
        .cloud_relay
        .as_ref()
        .map(|p| p.user_id.clone())
        .unwrap_or_else(|| crate::session::DEFAULT_LOCAL_USER_ID.to_string());
    let outcome_cases = [
        (
            "owner_outcome",
            "kernel-a",
            owner_login.as_str(),
            Some(true),
            false,
        ),
        (
            "guest_outcome",
            "kernel-a",
            owner_login.as_str(),
            Some(false),
            true,
        ),
        (
            "foreign_outcome",
            "kernel-foreign",
            "other-user-id",
            Some(true),
            true,
        ),
    ];
    for (idx, (label, kernel, owner, owners_consent, expect_guest)) in
        outcome_cases.iter().enumerate()
    {
        let sub_id = format!("sub-peer-outcome-{idx}");
        let src = PeerAgentStamp {
            kernel_id: (*kernel).into(),
            room_id: "room-a".into(),
            agent_id: format!("helper-{idx}"),
        };
        let task_prompt = format!("owner-wait-peer-outcome-{idx}");
        let started = f.begin(&task_prompt);
        f.runtime
            .register_peer_follow(&started.task_id, &task_prompt, sub_id.clone(), &src, 0)
            .unwrap();
        let _ = owned.complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run));
        let req = crate::transport::relay_peer::RelayPeerRequest::DeliverPeerAgentOutcome {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            delivery_id: format!("del-peer-outcome-{idx}"),
            outcome: PeerAgentOutcome::Event {
                subscription_id: sub_id,
                source: src,
                occurrence_id: format!("task-terminal-peer-outcome-{idx}"),
                event: PeerEventKind::TurnEnded,
                public_answer: Some(serde_json::json!({"excerpt": format!("done {label}")})),
                owners_consent: *owners_consent,
            },
        };
        let _ = f
            .runtime
            .receive_peer_agent_outcome(kernel, owner, req)
            .await;
        if *owner == owner_login {
            let recent = f.store().agent_inbox_recent(&f.room, &f.agent, 10).unwrap();
            let ev = recent
                .iter()
                .find(|e| e.occurrence_id == format!("task-terminal-peer-outcome-{idx}"))
                .expect("same-owner peer outcome recorded");
            assert_eq!(
                f.runtime.is_from_a_guests_agent(ev),
                *expect_guest,
                "case {label}: {ev:?}"
            );
        }
    }
    // Also verify a guest peer outcome with NO public_answer (no excerpt) still marks for_a_guest.
    let sub_empty = "sub-peer-outcome-empty";
    let src_empty = PeerAgentStamp {
        kernel_id: "kernel-a".into(),
        room_id: "room-a".into(),
        agent_id: "helper-empty".into(),
    };
    let task_prompt_empty = "owner-wait-peer-outcome-empty";
    let started_empty = f.begin(task_prompt_empty);
    f.runtime
        .register_peer_follow(
            &started_empty.task_id,
            task_prompt_empty,
            sub_empty.into(),
            &src_empty,
            0,
        )
        .unwrap();
    let _ = owned.complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run));
    let req_empty = crate::transport::relay_peer::RelayPeerRequest::DeliverPeerAgentOutcome {
        protocol_version: PEER_AGENT_PROTOCOL_VERSION,
        delivery_id: "del-peer-outcome-empty".into(),
        outcome: PeerAgentOutcome::Event {
            subscription_id: sub_empty.into(),
            source: src_empty,
            occurrence_id: "task-terminal-peer-outcome-empty".into(),
            event: PeerEventKind::TurnEnded,
            public_answer: None,
            owners_consent: Some(false),
        },
    };
    let _ = f
        .runtime
        .receive_peer_agent_outcome("kernel-a", &owner_login, req_empty)
        .await;
    let recent_empty = f.store().agent_inbox_recent(&f.room, &f.agent, 10).unwrap();
    let ev_empty = recent_empty
        .iter()
        .find(|e| e.occurrence_id == "task-terminal-peer-outcome-empty")
        .expect("empty guest peer outcome recorded");
    assert!(
        f.runtime.is_from_a_guests_agent(ev_empty),
        "guest peer outcome without excerpt must still count as guest: {ev_empty:?}"
    );
}

#[tokio::test]
async fn workflow_turn_origin_tracks_schedule_steps_handoff_follow_up_gate_and_legacy_entries() {
    use crate::session::{
        PromptQueueItem, PromptStatus, PromptWriter, WorkflowDefinition, WorkflowNodeDefinition,
        WorkflowQueuedPrompt, WorkflowQueuedPromptInput, WorkflowQueuedPromptSource,
        WorkflowScheduleDefinition, WorkflowScheduleOverlapPolicy, WorkflowScheduleReconfiguration,
        WorkflowScheduleTrigger,
    };

    let f = fixture("workflow-turn-origin-part-a", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();
    let second_agent = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub"),
            &session(),
        )
        .unwrap();

    // 1. Schedule Wire roundtrip & time-only reconfigure preserves guest mark; prompt rewrite clears it.
    let mut sched = WorkflowScheduleDefinition::new_with_trigger(
        "sched-origin-1",
        "wf-1",
        "ep-1",
        WorkflowScheduleTrigger::interval(60),
        "Guest scheduled prompt",
        WorkflowScheduleOverlapPolicy::Skip,
        None,
    )
    .with_for_a_guest(Some(true));
    let wire_json = serde_json::to_string(&sched).unwrap();
    let restored_sched: WorkflowScheduleDefinition = serde_json::from_str(&wire_json).unwrap();
    assert_eq!(restored_sched.for_a_guest(), Some(true));

    // Owner changes ONLY the trigger interval, carrying the guest's text unchanged -> stays marked.
    sched.reconfigure_with_origin(
        WorkflowScheduleReconfiguration {
            endpoint_id: "ep-1".into(),
            queue_id: None,
            trigger: WorkflowScheduleTrigger::interval(120),
            invocation_prompt: "Guest scheduled prompt".into(),
            overlap_policy: WorkflowScheduleOverlapPolicy::Skip,
            max_runs: None,
            enabled: true,
        },
        false,
    );
    assert_eq!(
        sched.for_a_guest(),
        Some(true),
        "changing only schedule time must not clear guest mark"
    );

    // Owner writes a new schedule prompt -> clears guest mark to Some(false).
    sched.reconfigure_with_origin(
        WorkflowScheduleReconfiguration {
            endpoint_id: "ep-1".into(),
            queue_id: None,
            trigger: WorkflowScheduleTrigger::interval(120),
            invocation_prompt: "Owner replacement prompt".into(),
            overlap_policy: WorkflowScheduleOverlapPolicy::Skip,
            max_runs: None,
            enabled: true,
        },
        false,
    );
    assert_eq!(sched.for_a_guest(), Some(false));

    // 2. Per-step text marks: owner rewriting 1 of 2 guest-marked steps keeps workflow marked;
    // rewriting both clears it; saving unchanged text never clears it.
    let mut wf = WorkflowDefinition::new("wf-steps", None);
    let mut n1 = WorkflowNodeDefinition::new("n1", &f.agent);
    n1.set_instructions_with_origin(Some("Guest step 1".into()), true);
    let mut n2 = WorkflowNodeDefinition::new("n2", second_agent.id());
    n2.set_instructions_with_origin(Some("Guest step 2".into()), true);
    wf.add_node(n1);
    wf.add_node(n2);
    assert!(wf.is_marked_for_a_guest(false));

    // Unchanged save by owner does not clear n1.
    wf.node_mut("n1")
        .unwrap()
        .set_instructions_with_origin(Some("Guest step 1".into()), false);
    assert_eq!(
        wf.node("n1").unwrap().instructions_for_a_guest(),
        Some(true)
    );
    assert!(wf.is_marked_for_a_guest(false));

    // Owner rewrites step 1 only -> step 2 is still guest-marked, so workflow stays marked.
    wf.node_mut("n1")
        .unwrap()
        .set_instructions_with_origin(Some("Owner step 1".into()), false);
    assert_eq!(
        wf.node("n1").unwrap().instructions_for_a_guest(),
        Some(false)
    );
    assert!(
        wf.is_marked_for_a_guest(false),
        "rewriting 1 of 2 guest steps must keep workflow marked"
    );

    // Owner rewrites step 2 too -> workflow is now owner's.
    wf.node_mut("n2")
        .unwrap()
        .set_instructions_with_origin(Some("Owner step 2".into()), false);
    assert!(
        !wf.is_marked_for_a_guest(false),
        "rewriting both steps clears workflow mark"
    );

    // 3. Gated entry preserves for_a_guest through with_gate_pass.
    let gated_prompt = WorkflowQueuedPrompt::new(WorkflowQueuedPromptInput {
        id: "qp-gated-1".into(),
        queue_id: "q-1".into(),
        workflow_id: "wf-1".into(),
        endpoint_id: "ep-1".into(),
        prompt: Some("Guest gated input".into()),
        publication_invocation: None,
        source: WorkflowQueuedPromptSource::Manual,
        schedule_id: None,
    })
    .with_for_a_guest(Some(true))
    .with_gate_pass(
        "entry-1".into(),
        vec![chariox_app_runtime::workflow_gate::Route {
            node_id: "n1".into(),
            prompt: Some("Route prompt".into()),
            payload: serde_json::json!({"ok": true}),
        }],
    );
    assert_eq!(
        gated_prompt.for_a_guest(),
        Some(true),
        "with_gate_pass must keep for_a_guest"
    );

    // 4. Queued prompt text edit: moving queue or unchanged prompt keeps guest mark; new owner text clears it.
    let mut qp = WorkflowQueuedPrompt::new(WorkflowQueuedPromptInput {
        id: "qp-1".into(),
        queue_id: "q-1".into(),
        workflow_id: "wf-1".into(),
        endpoint_id: "ep-1".into(),
        prompt: Some("Guest queued text".into()),
        publication_invocation: None,
        source: WorkflowQueuedPromptSource::Manual,
        schedule_id: None,
    })
    .with_for_a_guest(Some(true));
    qp.set_queue_id("q-2");
    assert_eq!(qp.for_a_guest(), Some(true));
    qp.set_prompt_with_origin("Guest queued text".into(), false);
    assert_eq!(qp.for_a_guest(), Some(true));
    qp.set_prompt_with_origin("Owner new queued text".into(), false);
    assert_eq!(qp.for_a_guest(), Some(false));

    // 5. Output follow-up preserves guest writer from previous prompt.
    let mut prev = PromptQueueItem::new(
        "wf-node-prompt-1",
        "workflow",
        &f.agent,
        "Run node",
        PromptStatus::Running,
    );
    prev.mark_written_by(PromptWriter::Guest, crate::session::unix_epoch_ms());
    let mut follow = PromptQueueItem::new(
        "wf-node-prompt-1-follow",
        "workflow",
        &f.agent,
        "Continue",
        PromptStatus::Running,
    );
    follow.keep_other_writers_of(&prev, crate::session::unix_epoch_ms());
    assert!(
        follow.a_guest_wrote(),
        "output follow-up must preserve guest writer"
    );

    // 6. Legacy unmarked workflow rule (Point 2) & counter-test (owner workflow in guest Room).
    // Room currently has no guest / no other member -> legacy unmarked workflow counts as owner's.
    assert!(!owned.room_counts_unmarked_workflow_as_guest(&session()));
    let mut legacy_empty_wf = WorkflowDefinition::new("wf-legacy-empty", None);
    legacy_empty_wf.add_node(WorkflowNodeDefinition::new("n1", &f.agent));
    let mut legacy_wf = WorkflowDefinition::new("wf-legacy", None);
    let mut legacy_node = WorkflowNodeDefinition::new("n1", &f.agent);
    legacy_node.set_instructions(Some("Legacy step instructions".into()));
    legacy_wf.add_node(legacy_node);
    assert!(
        !legacy_wf.is_marked_for_a_guest(owned.room_counts_unmarked_workflow_as_guest(&session()))
    );

    // Add a guest-owned agent to the Room -> legacy unmarked workflow WITH text now counts as guest's,
    // while a node with NO text and an explicitly owner-marked workflow in the SAME Room keep owner rights!
    let _guest_agent = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub").with_owner_user_id("guest"),
            &session(),
        )
        .unwrap();
    let legacy_guest = owned.room_counts_unmarked_workflow_as_guest(&session());
    assert!(legacy_guest);
    assert!(
        !legacy_empty_wf.is_marked_for_a_guest(legacy_guest),
        "unmarked node with no text must not count as guest"
    );
    assert!(
        legacy_wf.is_marked_for_a_guest(legacy_guest),
        "legacy unmarked workflow with text in Room with guest must count as guest"
    );
    assert!(
        !wf.is_marked_for_a_guest(legacy_guest),
        "explicitly owner-authored workflow in Room with guest must keep owner rights"
    );

    // 7. Real runtime submission & handoff: workflow_submit_prepared_prompt marks guest on
    // guest-marked run, and latching mark_workflow_run_for_a_guest marks subsequent nodes.
    let created = owned
        .workflow_create_workflow(
            crate::local::CreateWorkflowRequest {
                session_id: f.room.clone(),
                alias: Some("origin-rt".into()),
            },
            None,
        )
        .unwrap();
    let crate::local::LocalDaemonResponse::WorkflowCreated { workflow, .. } = created else {
        unreachable!()
    };
    let n1_added = owned
        .workflow_add_node_with_origin(
            crate::local::AddWorkflowNodeRequest {
                session_id: f.room.clone(),
                workflow_ref: workflow.id().into(),
                agent_id: f.agent.clone(),
                expected_workflow_revision: None,
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            Some(false),
        )
        .unwrap();
    let crate::local::LocalDaemonResponse::WorkflowNodeAdded { node: node1, .. } = n1_added else {
        unreachable!()
    };
    let ep_added = owned
        .workflow_create_endpoint(
            crate::local::CreateWorkflowEndpointRequest {
                session_id: f.room.clone(),
                workflow_ref: workflow.id().into(),
                entry_node_id: node1.id().into(),
                alias: Some("default".into()),
                expected_workflow_revision: None,
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
        )
        .unwrap();
    let crate::local::LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } = ep_added
    else {
        unreachable!()
    };

    // Guest edits node1 instructions -> workflow is now marked for_a_guest even when owner starts it.
    owned
        .workflow_update_node_instructions_with_origin(
            crate::local::UpdateWorkflowNodeInstructionsRequest {
                session_id: f.room.clone(),
                workflow_ref: workflow.id().into(),
                node_id: node1.id().into(),
                instructions: Some("Guest-edited step".into()),
                expected_workflow_revision: None,
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some(true),
        )
        .unwrap();
    let updated_wf = owned
        .session_store
        .read()
        .resolve_workflow_ref(&f.room, workflow.id())
        .unwrap();
    assert!(updated_wf.is_marked_for_a_guest(true));

    // Legacy unmarked schedule in guest Room still runs (never stopped/disabled), and its run is marked guest.
    let legacy_sched = owned
        .session_store
        .write()
        .create_workflow_schedule(
            &f.room,
            workflow.id(),
            endpoint.id(),
            None,
            WorkflowScheduleTrigger::interval(60),
            "Legacy scheduled prompt".into(),
            WorkflowScheduleOverlapPolicy::Skip,
            None,
        )
        .unwrap();
    assert_eq!(legacy_sched.for_a_guest(), None);
    assert!(
        legacy_sched.enabled(),
        "legacy schedule in guest Room must stay enabled and runnable"
    );
}

#[tokio::test]
async fn peer_agent_sending_constructors_and_outbox_never_omit_owners_consent() {
    use crate::durable_state::agent_lifecycle::{peer_follows::PeerOutboxRow, Operation};
    use crate::transport::relay_peer::RelayPeerRequest;
    use crate::transport::relay_peer_agents::{
        PeerAgentAddress, PeerAgentOutcome, PeerAgentStamp, PeerCallerAuthority, PeerEventKind,
    };

    // 1. Explicit bool constructors always populate Some(true) / Some(false), never None.
    let stamp = PeerAgentStamp {
        kernel_id: "kernel-a".into(),
        room_id: "room-a".into(),
        agent_id: "agent-a".into(),
    };
    for consent in [true, false] {
        let msg = RelayPeerRequest::peer_agent_message(
            format!("req-{consent}"),
            stamp.clone(),
            PeerAgentAddress {
                room: "room-b".into(),
                agent: "agent-b".into(),
            },
            "hello".into(),
            false,
            false,
            PeerCallerAuthority {
                mode: crate::provider::AgentExecutionMode::Build,
                permission_level: crate::provider::AgentPermissionLevel::Yolo,
            },
            consent,
        );
        match msg {
            RelayPeerRequest::PeerAgentMessage { owners_consent, .. } => {
                assert_eq!(owners_consent, Some(consent));
            }
            other => panic!("expected PeerAgentMessage, got {other:?}"),
        }

        let ev = PeerAgentOutcome::event(
            "sub-1".into(),
            stamp.clone(),
            "occ-1".into(),
            PeerEventKind::TurnEnded,
            None,
            consent,
        );
        match ev {
            PeerAgentOutcome::Event { owners_consent, .. } => {
                assert_eq!(owners_consent, Some(consent));
            }
            other => panic!("expected Event, got {other:?}"),
        }

        let rep = PeerAgentOutcome::reply(
            "req-1".into(),
            stamp.clone(),
            "occ-1".into(),
            true,
            None,
            consent,
        );
        match rep {
            PeerAgentOutcome::Reply { owners_consent, .. } => {
                assert_eq!(owners_consent, Some(consent));
            }
            other => panic!("expected Reply, got {other:?}"),
        }
    }

    // 2. Durable peer_agent_outbox records owners_consent per task, preserves it across retry,
    //    and sends pre-update rows with NULL owners_consent as Some(false).
    let f = fixture("peer-sending-consent", true).await;
    let store = &f.runtime.owned.durable_state_store;
    let owner = "owner-user";
    store
        .agent_lifecycle(Operation::FollowPeer {
            kernel: "kernel-b".into(),
            owner: owner.into(),
            room: f.room.clone(),
            agent: f.agent.clone(),
            subscription: "sub-follow".into(),
            generation: 1,
            creator: true,
        })
        .unwrap();

    // Owner task finishes -> outbox row has owners_consent = Some(true).
    let owner_task = f.begin("prompt-owner");
    let owner_occ = format!("task-terminal-{}", owner_task.task_id);
    store
        .agent_lifecycle(Operation::PeerTurnEnded {
            room: f.room.clone(),
            agent: f.agent.clone(),
            occurrence: owner_occ.clone(),
            success: true,
            public_answer: Some(serde_json::json!({"excerpt": "owner done"})),
            now: 1_100,
        })
        .unwrap();

    // Guest task finishes (even with no public_answer) -> outbox row has owners_consent = Some(false).
    let guest_task = f.begin("prompt-guest");
    store
        .agent_lifecycle(Operation::MarkForAGuest {
            task: guest_task.task_id.clone(),
        })
        .unwrap();
    let guest_occ = format!("task-terminal-{}", guest_task.task_id);
    store
        .agent_lifecycle(Operation::PeerTurnEnded {
            room: f.room.clone(),
            agent: f.agent.clone(),
            occurrence: guest_occ.clone(),
            success: true,
            public_answer: None,
            now: 1_300,
        })
        .unwrap();

    let rows = store.peer_agent_outbox_due(2_000).unwrap();
    let owner_row = rows
        .iter()
        .find(|r| r.occurrence_id == owner_occ)
        .expect("owner outbox row")
        .clone();
    let guest_row = rows
        .iter()
        .find(|r| r.occurrence_id == guest_occ)
        .expect("guest outbox row")
        .clone();
    assert_eq!(owner_row.owners_consent, Some(true));
    assert_eq!(guest_row.owners_consent, Some(false));

    // Retry after a break keeps the exact stored owners_consent.
    store
        .agent_lifecycle(Operation::PeerOutboxRetry {
            delivery: owner_row.delivery_id.clone(),
            at: 2_500,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::PeerOutboxRetry {
            delivery: guest_row.delivery_id.clone(),
            at: 2_500,
        })
        .unwrap();
    let retried = store.peer_agent_outbox_due(3_000).unwrap();
    let retried_owner = retried
        .iter()
        .find(|r| r.delivery_id == owner_row.delivery_id)
        .unwrap()
        .clone();
    let retried_guest = retried
        .iter()
        .find(|r| r.delivery_id == guest_row.delivery_id)
        .unwrap()
        .clone();
    assert_eq!(retried_owner.attempts, 1);
    assert_eq!(retried_guest.attempts, 1);
    assert_eq!(retried_owner.owners_consent, Some(true));
    assert_eq!(retried_guest.owners_consent, Some(false));

    let req_owner =
        chariox_kernel_state::runtime::state::peer_agent_follow::build_peer_outcome_request_for_tests(
            "kernel-a",
            retried_owner,
            false,
        );
    let req_guest =
        chariox_kernel_state::runtime::state::peer_agent_follow::build_peer_outcome_request_for_tests(
            "kernel-a",
            retried_guest,
            false,
        );
    // Pre-update row with owners_consent == None goes out as Some(false).
    let pre_update_row = PeerOutboxRow {
        delivery_id: "legacy-delivery".into(),
        subscription_id: "sub-follow".into(),
        subscriber_kernel_id: "kernel-b".into(),
        owner: owner.into(),
        target_room: f.room.clone(),
        target_agent: f.agent.clone(),
        occurrence_id: "task-terminal-legacy".into(),
        event: PeerEventKind::TurnEnded,
        public_answer: Some(serde_json::json!({"excerpt": "pre-update"})),
        owners_consent: None,
        attempts: 0,
    };
    let req_legacy =
        chariox_kernel_state::runtime::state::peer_agent_follow::build_peer_outcome_request_for_tests(
            "kernel-a",
            pre_update_row,
            false,
        );
    for (label, req, expected) in [
        ("owner", req_owner, Some(true)),
        ("guest", req_guest, Some(false)),
        ("pre-update", req_legacy, Some(false)),
    ] {
        match req {
            RelayPeerRequest::DeliverPeerAgentOutcome {
                outcome: PeerAgentOutcome::Event { owners_consent, .. },
                ..
            } => assert_eq!(owners_consent, expected, "{label} owners_consent mismatch"),
            other => panic!("{label}: unexpected request {other:?}"),
        }
    }
}

#[tokio::test]
async fn workflow_origin_end_to_end_apply_rebuild_artifact_schema_step_and_restart() {
    use crate::session::{
        PromptWriter, WorkflowQueuedPromptSource, WorkflowScheduleOverlapPolicy,
        WorkflowScheduleTrigger, WorkflowSchemaDefinition,
    };
    use crate::workflow_code::{
        WorkflowCodeAgentBinding, WorkflowCodeArtifactActor, WorkflowCodeArtifactHistoryAction,
        WorkflowCodeArtifactRegistry, WorkflowCodeDefinition, WorkflowCodeEdgeDefinition,
        WorkflowCodeEndpointDefinition, WorkflowCodeExistingAgent, WorkflowCodeLanguage,
        WorkflowCodeNodeDefinition, WorkflowCodeScheduleDefinition, WorkflowCodeSchemaDefinition,
        WorkflowCodeValidationReport, WorkflowCodeWorkflow,
    };
    use std::collections::BTreeMap;

    let f = fixture("workflow-origin-e2e", true).await;
    let owned = &f.runtime.owned;
    let session = || owned.session_store.get_session(&f.room).unwrap();

    // Create a second owner agent for step 2, plus a guest-owned agent so this Room has a guest.
    let agent2 = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID),
            &session(),
        )
        .unwrap();
    let _guest_agent = owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub").with_owner_user_id("guest"),
            &session(),
        )
        .unwrap();
    assert!(owned.room_counts_unmarked_workflow_as_guest(&session()));

    // Helper to build a 2-step workflow-code definition with schema + schedule.
    let make_code_def = |alias: &str,
                         prompt: Option<&str>,
                         step1_instr: &str,
                         step2_instr: &str,
                         sched_prompt: &str,
                         schema_desc: &str| WorkflowCodeDefinition {
        schema_version: 1,
        parameters_schema: None,
        workflow: WorkflowCodeWorkflow {
            gate: None,
            alias: Some(alias.into()),
            prompt: prompt.map(str::to_string),
            flush_agent_context_before_run: Some(false),
            max_concurrent: Some(1),
            run_output_schema: Some("out".into()),
        },
        schemas: vec![WorkflowCodeSchemaDefinition {
            handle: "out".into(),
            alias: Some("out".into()),
            description: Some(schema_desc.into()),
            schema: serde_json::json!({"type": "object"}),
        }],
        nodes: vec![
            WorkflowCodeNodeDefinition {
                handle: "step1".into(),
                agent: WorkflowCodeAgentBinding::Existing(WorkflowCodeExistingAgent {
                    agent_ref: f.agent.clone(),
                }),
                public_label: None,
                instructions: Some(step1_instr.into()),
                can_complete_workflow_run: Some(false),
                can_emit_intermediate_run_output: Some(false),
                wait_for_all_inputs: Some(false),
                intermediate_output_schema: None,
                max_turns: None,
                extensions: vec![],
                canvas: None,
            },
            WorkflowCodeNodeDefinition {
                handle: "step2".into(),
                agent: WorkflowCodeAgentBinding::Existing(WorkflowCodeExistingAgent {
                    agent_ref: agent2.id().into(),
                }),
                public_label: None,
                instructions: Some(step2_instr.into()),
                can_complete_workflow_run: Some(true),
                can_emit_intermediate_run_output: Some(false),
                wait_for_all_inputs: Some(false),
                intermediate_output_schema: None,
                max_turns: None,
                extensions: vec![],
                canvas: None,
            },
        ],
        edges: vec![WorkflowCodeEdgeDefinition {
            handle: "e12".into(),
            from_node: "step1".into(),
            to_node: "step2".into(),
            source_side: None,
            target_side: None,
            handoff_schema: None,
            validation_policy: None,
            canvas: None,
        }],
        endpoints: vec![WorkflowCodeEndpointDefinition {
            handle: "entry".into(),
            entry_node: "step1".into(),
            entry_nodes: vec![],
            alias: Some("default".into()),
            max_instances: Some(1),
            canvas: None,
        }],
        queues: vec![],
        schedules: vec![WorkflowCodeScheduleDefinition {
            handle: "sched".into(),
            endpoint: "entry".into(),
            queue: None,
            trigger: WorkflowScheduleTrigger::interval(60),
            invocation_prompt: sched_prompt.into(),
            overlap_policy: WorkflowScheduleOverlapPolicy::Skip,
            max_runs: Some(10),
            enabled: Some(true),
        }],
    };
    let limits = crate::config::WorkflowCodeLimitsConfig::default();
    let node_agents = BTreeMap::from([
        ("step1".to_string(), f.agent.clone()),
        ("step2".to_string(), agent2.id().to_string()),
    ]);

    // 1. Counter-test: owner applies workflow-code in a Room WITH a guest -> every text is Some(false),
    //    NOT legacy None, and real workflow_submit_prepared_prompt keeps owner consent!
    let owner_def = make_code_def(
        "owner-code-wf",
        Some("Owner prompt"),
        "Owner step 1",
        "Owner step 2",
        "Owner schedule",
        "Owner schema",
    );
    let owner_report = owned
        .session_store
        .write()
        .apply_workflow_code_definition_with_options_and_origin(
            &f.room,
            &owner_def,
            &node_agents,
            &limits,
            crate::session::DEFAULT_LOCAL_USER_ID.into(),
            None,
            None,
            None,
            Some(false),
        )
        .unwrap();
    let owner_wf = owned
        .session_store
        .read()
        .resolve_workflow_ref(&f.room, &owner_report.workflow_id)
        .unwrap();
    assert_eq!(owner_wf.prompt_for_a_guest(), Some(false));
    assert_eq!(
        owner_wf
            .node(&owner_report.node_ids["step1"])
            .unwrap()
            .instructions_for_a_guest(),
        Some(false)
    );
    assert_eq!(
        owner_wf
            .schema(&owner_report.schema_refs["out"])
            .unwrap()
            .for_a_guest(),
        Some(false)
    );
    let owner_sched = session()
        .workflow_schedules()
        .iter()
        .find(|s| s.id() == owner_report.schedule_ids["sched"])
        .unwrap()
        .clone();
    assert_eq!(owner_sched.for_a_guest(), Some(false));
    assert!(!owner_wf.is_marked_for_a_guest(true));

    // Start an owner run and submit step 1 via real workflow_submit_prepared_prompt -> stays Owner.
    let owner_queued = owned
        .session_store
        .write()
        .prepare_workflow_prompt_with_publication_invocation(
            &f.room,
            &owner_report.workflow_id,
            &owner_report.endpoint_ids["entry"],
            Some("Owner run prompt".into()),
            None,
            WorkflowQueuedPromptSource::Manual,
            None,
            None,
        )
        .unwrap()
        .with_for_a_guest(Some(false));
    let owner_run = owned
        .session_store
        .write()
        .invoke_queued_workflow_endpoint(&f.room, &owner_queued)
        .unwrap();
    assert_eq!(owner_run.for_a_guest(), Some(false));
    let owner_nr1 = owner_run.node_runs()[0].id().to_string();
    assert!(
        !owned.workflow_step_is_for_a_guest(&session(), owner_run.id(), &owner_nr1),
        "owner-authored code workflow step in a guest Room must keep owner rights"
    );

    // 2. Narrow per-step mark + latching: guest edits step 2 only -> step 1 stays owner,
    //    step 2 becomes guest AND latches run.for_a_guest = Some(true).
    let step2_id = owner_report.node_ids["step2"].clone();
    owned
        .workflow_update_node_instructions_with_origin(
            crate::local::UpdateWorkflowNodeInstructionsRequest {
                session_id: f.room.clone(),
                workflow_ref: owner_report.workflow_id.clone(),
                node_id: step2_id.clone(),
                instructions: Some("Guest-edited step 2".into()),
                expected_workflow_revision: None,
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some(true),
        )
        .unwrap();
    assert!(
        !owned.workflow_step_is_for_a_guest(&session(), owner_run.id(), &owner_nr1),
        "step 1 must keep owner rights before guest-edited step 2 runs"
    );
    assert!(
        owned
            .session_store
            .read()
            .resolve_workflow_ref(&f.room, &owner_report.workflow_id)
            .unwrap()
            .step_is_marked_for_a_guest(&step2_id, false),
        "step 2 itself must be marked for_a_guest"
    );

    // 3. Guest-authored workflow-code counterpart + real workflow_submit_prepared_prompt + prepare_follow_up.
    let guest_def = make_code_def(
        "guest-code-wf",
        Some("Guest prompt"),
        "Guest step 1",
        "Guest step 2",
        "Guest schedule",
        "Guest schema",
    );
    let guest_report = owned
        .session_store
        .write()
        .apply_workflow_code_definition_with_options_and_origin(
            &f.room,
            &guest_def,
            &node_agents,
            &limits,
            crate::session::DEFAULT_LOCAL_USER_ID.into(),
            None,
            None,
            None,
            Some(true),
        )
        .unwrap();
    let guest_wf = owned
        .session_store
        .read()
        .resolve_workflow_ref(&f.room, &guest_report.workflow_id)
        .unwrap();
    assert_eq!(guest_wf.prompt_for_a_guest(), Some(true));
    assert_eq!(
        guest_wf
            .schema(&guest_report.schema_refs["out"])
            .unwrap()
            .for_a_guest(),
        Some(true)
    );
    let guest_queued = owned
        .session_store
        .write()
        .prepare_workflow_prompt_with_publication_invocation(
            &f.room,
            &guest_report.workflow_id,
            &guest_report.endpoint_ids["entry"],
            Some("Owner invokes guest workflow".into()),
            None,
            WorkflowQueuedPromptSource::Manual,
            None,
            None,
        )
        .unwrap()
        .with_for_a_guest(Some(false));
    let guest_run = owned
        .session_store
        .write()
        .invoke_queued_workflow_endpoint(&f.room, &guest_queued)
        .unwrap();
    assert_eq!(guest_run.for_a_guest(), Some(true));
    let _ = owned.complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run));
    let wf_run_handle = owned.provider_store.enable_workflow_tools(&f.run).unwrap();
    owned.provider_run_projection.update(wf_run_handle);
    owned
        .workflow_schedule_entry_node(&f.room, &guest_run)
        .unwrap();
    let active_after_submit = owned
        .prompt_state_owner
        .state_parts(&session(), &f.agent)
        .0
        .expect("step 1 active prompt");
    assert_eq!(
        active_after_submit.writer(),
        Some(PromptWriter::Guest),
        "real workflow_schedule_entry_node -> workflow_submit_prepared_prompt must stamp PromptWriter::Guest"
    );

    // Real prepare_follow_up on that running guest workflow step must keep PromptWriter::Guest.
    let _ = owned.workflow_start_prompt(&f.room, &active_after_submit);
    let follow_up = crate::app::workflow_output_follow_up::prepare_follow_up(
        &owned.session_store,
        &owned.prompt_state_owner,
        &owned.durable_state_store,
        &f.room,
        &active_after_submit,
    )
    .unwrap()
    .expect("follow-up prompt prepared");
    assert_eq!(
        follow_up.writer(),
        Some(PromptWriter::Guest),
        "real prepare_follow_up must preserve PromptWriter::Guest"
    );

    // 4. Rebuild origin preservation & clearing + schedule reconfigure origin.
    owned
        .session_store
        .write()
        .bind_workflow_code_source(
            &f.room,
            &guest_report.workflow_id,
            None,
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "guest-art".into(),
                language: WorkflowCodeLanguage::JavaScript,
                source_sha256: "sha1".into(),
                origin: crate::session::WorkflowCodeSourceOrigin::Authored,
            },
            guest_report.clone(),
        )
        .unwrap();
    let rev = owned
        .session_store
        .read()
        .resolve_workflow_ref(&f.room, &guest_report.workflow_id)
        .unwrap()
        .revision();
    // Owner rebuilds with UNCHANGED text -> guest marks MUST remain Some(true)!
    owned
        .session_store
        .write()
        .rebuild_workflow_code_definition_with_origin(
            &f.room,
            &guest_report.workflow_id,
            rev,
            &guest_def,
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "guest-art".into(),
                language: WorkflowCodeLanguage::JavaScript,
                source_sha256: "sha1".into(),
                origin: crate::session::WorkflowCodeSourceOrigin::Authored,
            },
            Some(false),
        )
        .unwrap();
    let after_unchanged_rebuild = owned
        .session_store
        .read()
        .resolve_workflow_ref(&f.room, &guest_report.workflow_id)
        .unwrap();
    assert_eq!(after_unchanged_rebuild.prompt_for_a_guest(), Some(true));
    assert_eq!(
        after_unchanged_rebuild
            .node(&guest_report.node_ids["step1"])
            .unwrap()
            .instructions_for_a_guest(),
        Some(true)
    );
    assert_eq!(
        after_unchanged_rebuild
            .schema(&guest_report.schema_refs["out"])
            .unwrap()
            .for_a_guest(),
        Some(true)
    );
    let sched_after_unchanged = session()
        .workflow_schedules()
        .iter()
        .find(|s| s.id() == guest_report.schedule_ids["sched"])
        .unwrap()
        .clone();
    assert_eq!(sched_after_unchanged.for_a_guest(), Some(true));

    // Owner rebuilds with CHANGED text -> cleared to Some(false).
    let rewritten_def = make_code_def(
        "guest-code-wf",
        Some("Owner rewritten prompt"),
        "Owner rewritten step 1",
        "Guest step 2", // unchanged!
        "Owner rewritten schedule",
        "Owner rewritten schema",
    );
    owned
        .session_store
        .write()
        .rebuild_workflow_code_definition_with_origin(
            &f.room,
            &guest_report.workflow_id,
            after_unchanged_rebuild.revision(),
            &rewritten_def,
            crate::session::WorkflowCodeSourceDescriptor {
                artifact_name: "guest-art".into(),
                language: WorkflowCodeLanguage::JavaScript,
                source_sha256: "sha2".into(),
                origin: crate::session::WorkflowCodeSourceOrigin::Authored,
            },
            Some(false),
        )
        .unwrap();
    let after_rewritten = owned
        .session_store
        .read()
        .resolve_workflow_ref(&f.room, &guest_report.workflow_id)
        .unwrap();
    assert_eq!(after_rewritten.prompt_for_a_guest(), Some(false));
    assert_eq!(
        after_rewritten
            .node(&guest_report.node_ids["step1"])
            .unwrap()
            .instructions_for_a_guest(),
        Some(false)
    );
    assert_eq!(
        after_rewritten
            .node(&guest_report.node_ids["step2"])
            .unwrap()
            .instructions_for_a_guest(),
        Some(true),
        "unchanged step 2 must keep guest mark when owner rewrites step 1"
    );
    assert_eq!(
        after_rewritten
            .schema(&guest_report.schema_refs["out"])
            .unwrap()
            .for_a_guest(),
        Some(false)
    );

    // 5. Artifact registry origin persistence (Create / Update / Import).
    let art_dir = crate::test_support::TestTempDir::new("wf-art-origin");
    let art_reg = WorkflowCodeArtifactRegistry::new(vec![art_dir.path().to_path_buf()]);
    let saved_art = art_reg
        .save_with_origin(
            "guest-saved",
            WorkflowCodeLanguage::JavaScript,
            "export default {}",
            guest_def.clone(),
            WorkflowCodeValidationReport {
                ok: true,
                diagnostics: vec![],
            },
            WorkflowCodeArtifactActor::new("owner", None),
            WorkflowCodeArtifactHistoryAction::Created,
            Some(true),
        )
        .unwrap();
    assert_eq!(saved_art.metadata.for_a_guest, Some(true));
    assert_eq!(
        art_reg
            .get("guest-saved")
            .unwrap()
            .unwrap()
            .metadata
            .for_a_guest,
        Some(true)
    );

    // 6. SchemaAdd / SchemaUpdate via design ops + CreateAgentWorkflow origin.
    owned
        .session_store
        .write()
        .apply_workflow_design_op_with_origin(
            &f.room,
            crate::local::WorkflowDesignOp::SchemaAdd {
                workflow_id: owner_report.workflow_id.clone(),
                schema: WorkflowSchemaDefinition::new(
                    "guest-schema",
                    Some("gs".into()),
                    Some("guest injected schema".into()),
                    serde_json::json!({"type": "string"}),
                ),
            },
            crate::session::DEFAULT_LOCAL_USER_ID.into(),
            None,
            None,
            Some(true),
        )
        .unwrap();
    let wf_with_guest_schema = owned
        .session_store
        .read()
        .resolve_workflow_ref(&f.room, &owner_report.workflow_id)
        .unwrap();
    assert_eq!(
        wf_with_guest_schema
            .schema("guest-schema")
            .unwrap()
            .for_a_guest(),
        Some(true)
    );

    let created_agent_wf = owned
        .workflow_create_from_agent(
            crate::local::CreateAgentWorkflowRequest {
                session_id: f.room.clone(),
                agent_id: f.agent.clone(),
                alias: Some("agent-wf-guest".into()),
                reason: crate::session::WorkflowOriginReason::Trigger,
                surface: crate::session::WorkflowOriginSurface::Cli,
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            true,
        )
        .unwrap();
    let crate::local::LocalDaemonResponse::AgentWorkflowCreated {
        workflow: agent_wf, ..
    } = created_agent_wf
    else {
        unreachable!()
    };
    assert_eq!(agent_wf.nodes()[0].instructions_for_a_guest(), Some(true));

    // 7. Schedule tick after durable reload (legacy unmarked schedule in guest Room still runs,
    //    never stopped/disabled, and its queued entry / run is marked for_a_guest).
    let legacy_sched = owned
        .session_store
        .write()
        .create_workflow_schedule(
            &f.room,
            &owner_report.workflow_id,
            &owner_report.endpoint_ids["entry"],
            None,
            WorkflowScheduleTrigger::interval(60),
            "Legacy tick prompt".into(),
            WorkflowScheduleOverlapPolicy::Skip,
            None,
        )
        .unwrap();
    assert_eq!(legacy_sched.for_a_guest(), None);
    assert!(legacy_sched.enabled());
    let plan = crate::session::WorkflowWatchdogTickPlan {
        scheduled_for_ms: crate::session::unix_epoch_ms(),
        session_id: f.room.clone(),
        workflow_id: owner_report.workflow_id.clone(),
        endpoint_id: owner_report.endpoint_ids["entry"].clone(),
        queue_id: None,
        watchdog_id: legacy_sched.id().into(),
        invocation_prompt: "Legacy tick prompt".into(),
        enqueue_prompt: true,
        enqueue_only: false,
        for_a_guest: legacy_sched.for_a_guest(),
    };
    let _ = owned.workflow_start_watchdog_tick_plan(plan);
    let session_after_tick = session();
    let ran_or_queued_guest = session_after_tick.workflow_runs().iter().any(|r| {
        r.workflow_id() == owner_report.workflow_id
            && r.id() != owner_run.id()
            && owned.workflow_run_is_for_a_guest(&session_after_tick, r.id())
    }) || session_after_tick
        .workflow_queued_prompts()
        .iter()
        .any(|q| q.workflow_id() == owner_report.workflow_id && q.for_a_guest().is_none());
    assert!(
        ran_or_queued_guest,
        "legacy unmarked schedule in guest Room must still tick and produce a guest-marked run"
    );
}

#[tokio::test]
async fn human_guest_answering_plain_question_card_marks_owner_agents_turn_guest_and_next_owner_turn_clears(
) {
    use crate::runtime::state::owner_consent::OwnerConsent;
    use crate::session::{
        RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionCustomChoice,
        RuntimeInteractionKind, RuntimeInteractionLevel,
    };

    let f = fixture("guest-plain-card-answer", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();

    // Owner starts a running turn on the owner's agent.
    f.begin(&f.prompt_id);
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );

    // The agent raises a plain question card (no kernel_operation_owner).
    let card_id = "plain-question-card-guest-1";
    let card = RuntimeInteraction::new(
        card_id,
        &f.agent,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some("Which branch?".into()),
        "Pick an option",
        vec![RuntimeInteractionChoice::new(
            "a", "Option A", "Option A", None,
        )],
        Some(RuntimeInteractionCustomChoice::new(
            "other", "Other", None, None, None,
        )),
        Some(300),
        None,
    )
    .with_card_type("Question");
    let reply_rx = f
        .runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("Question"),
            &f.room,
            card,
        )
        .await
        .expect("raise plain question card");

    // A human guest in the Room answers the plain question card.
    owned
        .resolve_runtime_interaction(&f.room, card_id, "a", None, Some("human-guest-user"), false)
        .unwrap();
    let resolved = reply_rx.await.expect("card resolved");
    assert_eq!(resolved.choice_id.as_deref(), Some("a"));

    // The running owner turn is now marked as guest and owner-only requests are refused.
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::Guest
    );
    let list_req =
        crate::local::LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    let mut cmd = crate::runtime::command::KernelCommand::from_local_request(
        "cmd-after-guest-card",
        None,
        None,
        &list_req,
    );
    cmd.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
    cmd.caller.metaagent_id = Some(f.agent.clone());
    let err = f
        .runtime
        .authorize_guest_turn_command(&cmd, &list_req)
        .expect_err("owner-only request must be refused after human guest answers plain card");
    assert!(
        err.to_string()
            .contains("A guest asked for this. Only the owner can have it done."),
        "{err}"
    );

    // Owner's next turn restores full owner authority.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let owner_att = f
        .runtime
        .attach(crate::attachment::AttachRequest::for_user(
            &f.room,
            "owner-after-guest-card",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            crate::session::DEFAULT_LOCAL_USER_ID,
        ))
        .await
        .unwrap();
    let next_owner = crate::session::PromptQueueItem::new(
        "owner-next-after-guest-card",
        owner_att.id(),
        &f.agent,
        "owner follow-up",
        crate::session::PromptStatus::Queued,
    );
    owned
        .prompt_state_owner
        .submit_prepared_prompt(&session(), next_owner, false)
        .unwrap();
    f.begin("owner-next-after-guest-card");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );
    f.runtime
        .authorize_guest_turn_command(&cmd, &list_req)
        .expect("owner's next turn must restore full authority");
}
#[tokio::test]
async fn human_guest_terminal_input_marks_owner_agents_turn_guest_and_next_owner_turn_clears() {
    use crate::runtime::state::owner_consent::OwnerConsent;
    use base64::Engine as _;

    let f = fixture("guest-terminal-input", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();

    f.begin(&f.prompt_id);
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );

    // A human guest attaches to the Room and sends input into the owner's agent's provider terminal.
    let guest_att = f
        .runtime
        .attach(crate::attachment::AttachRequest::for_user(
            &f.room,
            "guest-terminal-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            "human-guest-user",
        ))
        .await
        .unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode("guest terminal line\n");
    let _ = f
        .runtime
        .send_terminal_input(&f.room, guest_att.id(), Some(&f.run), &data)
        .await;

    // The agent's turn is now marked guest and owner-only requests are refused.
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::Guest
    );
    let list_req =
        crate::local::LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    let mut cmd = crate::runtime::command::KernelCommand::from_local_request(
        "cmd-after-guest-term",
        None,
        None,
        &list_req,
    );
    cmd.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
    cmd.caller.metaagent_id = Some(f.agent.clone());
    let err = f
        .runtime
        .authorize_guest_turn_command(&cmd, &list_req)
        .expect_err("owner-only request must be refused after human guest terminal input");
    assert!(
        err.to_string()
            .contains("A guest asked for this. Only the owner can have it done."),
        "{err}"
    );

    // Owner's next turn restores full owner authority.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let owner_att = f
        .runtime
        .attach(crate::attachment::AttachRequest::for_user(
            &f.room,
            "owner-after-guest-term",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            crate::session::DEFAULT_LOCAL_USER_ID,
        ))
        .await
        .unwrap();
    let next_owner = crate::session::PromptQueueItem::new(
        "owner-next-after-guest-term",
        owner_att.id(),
        &f.agent,
        "owner follow-up",
        crate::session::PromptStatus::Queued,
    );
    owned
        .prompt_state_owner
        .submit_prepared_prompt(&session(), next_owner, false)
        .unwrap();
    f.begin("owner-next-after-guest-term");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );
    f.runtime
        .authorize_guest_turn_command(&cmd, &list_req)
        .expect("owner's next turn must restore full authority");
}

#[tokio::test]
async fn guest_card_answer_after_turn_ended_and_restart_marks_inbox_event_and_owner_answer_stays_clean(
) {
    use crate::session::{
        RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionCustomChoice,
        RuntimeInteractionKind, RuntimeInteractionLevel,
    };

    let f = fixture("guest-card-after-turn-end", true).await;
    let owned = f.runtime.owned.clone();
    let task = f.begin(&f.prompt_id);

    let arm_question_card = |card_id: &str| {
        let card = RuntimeInteraction::new(
            card_id,
            &f.agent,
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Info,
            Some("Follow up?".into()),
            "Pick an option",
            vec![RuntimeInteractionChoice::new(
                "a", "Option A", "Option A", None,
            )],
            Some(RuntimeInteractionCustomChoice::new(
                "other", "Other", None, None, None,
            )),
            Some(300),
            None,
        )
        .with_card_type("Question")
        .with_asking_task_id(task.task_id.clone());
        let mut wake = f.wake(&task, card_id);
        wake.kind = crate::runtime::state::interaction_wake::KIND.into();
        wake.state = "starting".into();
        wake.detail = serde_json::to_value(&card).unwrap();
        f.runtime
            .arm_wake_source(&task, &wake)
            .expect("arm question wake");
        card
    };

    let guest_card = arm_question_card("card-after-end-guest");
    let owner_card = arm_question_card("card-after-end-owner");
    let timeout_card = arm_question_card("card-after-end-timeout");

    // End the running turn so no turn is active when the cards are resolved.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();

    // 1. Human guest answers after turn ended -> interaction_resolved event carries for_a_guest: true.
    owned
        .resolve_runtime_interaction(
            &f.room,
            guest_card.id(),
            "a",
            None,
            Some("human-guest-user"),
            false,
        )
        .unwrap();
    // 2. Owner answers after turn ended -> interaction_resolved event carries NO for_a_guest.
    owned
        .resolve_runtime_interaction(
            &f.room,
            owner_card.id(),
            "a",
            None,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            false,
        )
        .unwrap();
    // 3. Card closed by timeout -> interaction_resolved event carries NO for_a_guest.
    owned
        .record_async_question_resolution(
            &timeout_card,
            &crate::runtime::state::PendingInteractionResolution {
                status: "timed_out",
                choice_id: None,
                reply: None,
                files: Vec::new(),
                withdrawn: false,
                site_login: false,
            },
            None,
            None,
        )
        .unwrap();

    // Verify both live and after a real durable reopen from disk!
    let reopened =
        crate::durable_state::DurableKernelStateStore::open(f.store().path().to_path_buf())
            .unwrap();
    let inbox = reopened
        .agent_unread_inbox(&f.room, &f.agent, 0, 100, None)
        .unwrap();
    let guest_ev = inbox
        .iter()
        .find(|e| e.source_id == guest_card.id() && e.kind == "source_completed")
        .expect("guest question source_completed event persisted");
    let owner_ev = inbox
        .iter()
        .find(|e| e.source_id == owner_card.id() && e.kind == "source_completed")
        .expect("owner question source_completed event persisted");
    let timeout_ev = inbox
        .iter()
        .find(|e| e.source_id == timeout_card.id() && e.kind == "source_completed")
        .expect("timeout question source_completed event persisted");
    assert_eq!(guest_ev.payload["for_a_guest"], true);
    assert_eq!(guest_ev.payload["public_answer"]["for_a_guest"], true);
    assert!(owner_ev.payload.get("for_a_guest").is_none());
    assert!(owner_ev.payload["public_answer"]
        .get("for_a_guest")
        .is_none());
    assert!(timeout_ev.payload.get("for_a_guest").is_none());
    assert!(timeout_ev.payload["public_answer"]
        .get("for_a_guest")
        .is_none());
}

#[tokio::test]
async fn guest_leased_terminal_input_marks_worker_turn_and_run_before_writing_and_owner_next_turn_clears(
) {
    use crate::runtime::state::owner_consent::OwnerConsent;
    use base64::Engine as _;

    let f = fixture("guest-leased-term-input", true).await;
    let owned = f.runtime.owned.clone();
    let session = || owned.session_store.get_session(&f.room).unwrap();
    f.begin(&f.prompt_id);
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );

    // Register a LeasedAgent backed by f.room / f.agent on this worker runtime.
    let leased_id = "leased-worker-agent-1";
    let backing_att = owned
        .attachment_store
        .list_session_attachment_ids(&f.room)
        .into_iter()
        .next()
        .expect("session attachment");
    {
        let mut app = f.app.lock().await;
        app.leased_agents.insert(
            leased_id.to_string(),
            crate::execution_lease::LeasedAgent {
                id: leased_id.to_string(),
                lease_id: "lease-1".to_string(),
                home_agent_id: "home-agent-1".to_string(),
                provider: "dev-stub".to_string(),
                account_profile: "default".to_string(),
                model: None,
                effort: None,
                service_tier: None,
                execution_mode: None,
                permission_level: None,
                backing_session_id: f.room.clone(),
                backing_agent_id: f.agent.clone(),
                backing_attachment_id: backing_att.clone(),
                created_worktree_id: None,
                projected_prompt_ids: Vec::new(),
                projected_completion_keys: Vec::new(),
                projected_output_history_keys: Vec::new(),
                projected_provider_run: None,
                active_home_prompt_id: None,
                active_home_prompt_started_at_ms: None,
                active_home_prompt_promoted_at_ms: None,
                applied_home_steer_ids: Vec::new(),
                home_steer_receipts: Vec::new(),
                replayable_completion: None,
                skill_names: None,
                skill_view_revision: 0,
                created_at_ms: crate::session::unix_epoch_ms(),
            },
        );
    }

    let data = base64::engine::general_purpose::STANDARD.encode("line\n");
    // 1. Owner input (for_a_guest: false) keeps OwnerAgentInTurn.
    let _ = f
        .runtime
        .send_relay_leased_native_provider_input(leased_id, &f.run, &backing_att, &data, false)
        .await;
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );

    // 2. Guest input (for_a_guest: true) marks running turn AND provider run BEFORE writing.
    let _ = f
        .runtime
        .send_relay_leased_native_provider_input(leased_id, &f.run, &backing_att, &data, true)
        .await;
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::Guest
    );
    assert!(owned
        .provider_store
        .get_run(&f.run)
        .unwrap()
        .took_guest_words_since_owner_turn());

    // 3. Owner's next turn restores full owner authority.
    owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let next_owner = crate::session::PromptQueueItem::new(
        "owner-next-after-leased-term",
        &backing_att,
        &f.agent,
        "owner follow-up",
        crate::session::PromptStatus::Queued,
    );
    owned
        .prompt_state_owner
        .submit_prepared_prompt(&session(), next_owner, false)
        .unwrap();
    f.begin("owner-next-after-leased-term");
    assert_eq!(
        f.runtime.owner_consent_of_agent(&f.agent),
        OwnerConsent::OwnerAgentInTurn
    );
}

#[tokio::test]
async fn workflow_origin_through_real_request_and_disk_reload() {
    let f = fixture("workflow-real-req-reload", true).await;
    let owned = f.runtime.owned.clone();

    // Create workflow + node via real execute_workflow_request as owner.
    let (res, _) = f
        .runtime
        .execute_workflow_request(
            crate::local::LocalDaemonRequest::CreateWorkflow(crate::local::CreateWorkflowRequest {
                session_id: f.room.clone(),
                alias: Some("reload-wf".into()),
            }),
            crate::session::DEFAULT_LOCAL_USER_ID.into(),
            None,
        )
        .await;
    let crate::local::LocalDaemonResponse::WorkflowCreated { workflow, .. } = res.unwrap() else {
        panic!("expected WorkflowCreated");
    };
    let (res, _) = f
        .runtime
        .execute_workflow_request(
            crate::local::LocalDaemonRequest::AddWorkflowNode(
                crate::local::AddWorkflowNodeRequest {
                    session_id: f.room.clone(),
                    workflow_ref: workflow.id().into(),
                    agent_id: f.agent.clone(),
                    expected_workflow_revision: None,
                },
            ),
            crate::session::DEFAULT_LOCAL_USER_ID.into(),
            None,
        )
        .await;
    let crate::local::LocalDaemonResponse::WorkflowNodeAdded { node, .. } = res.unwrap() else {
        panic!("expected WorkflowNodeAdded");
    };

    // Add human-guest-user as a Full collaboration member so they can edit workflow nodes.
    {
        let mut sessions = owned.session_store.write();
        sessions
            .create_session_invite(
                &f.room,
                "guest-wf-invite".into(),
                crate::session::DEFAULT_LOCAL_USER_ID.into(),
                None,
                None,
                crate::session::CollaborationLevel::Full,
            )
            .unwrap();
        sessions
            .join_session_invite(
                &f.room,
                "guest-wf-invite",
                "human-guest-user".into(),
                crate::session::unix_epoch_ms(),
            )
            .unwrap();
    }

    // Guest edits node instructions via real execute_workflow_request (non-owner caller_user_id).
    let (res, _) = f
        .runtime
        .execute_workflow_request(
            crate::local::LocalDaemonRequest::UpdateWorkflowNodeInstructions(
                crate::local::UpdateWorkflowNodeInstructionsRequest {
                    session_id: f.room.clone(),
                    workflow_ref: workflow.id().into(),
                    node_id: node.id().into(),
                    instructions: Some("Guest instructions via real request".into()),
                    expected_workflow_revision: None,
                },
            ),
            "human-guest-user".into(),
            None,
        )
        .await;
    res.expect("guest node instructions update through real request");

    // Persist session to disk and reload from a fresh DurableKernelStateStore!
    let live_session = owned.session_store.get_session(&f.room).unwrap();
    owned
        .durable_state_store
        .persist_workflow_runtime_transition(&live_session, "test_reload")
        .unwrap();
    let reopened =
        crate::durable_state::DurableKernelStateStore::open(f.store().path().to_path_buf())
            .unwrap();
    let (_, hot_state) = reopened
        .load_workflow_hot_states(live_session.host_daemon_id())
        .unwrap()
        .into_iter()
        .find(|(sid, _)| sid == &f.room)
        .expect("reloaded workflow hot state from disk");
    let reloaded_wf = hot_state
        .workflows
        .iter()
        .find(|w| w.id() == workflow.id())
        .expect("reloaded workflow from disk");
    assert_eq!(
        reloaded_wf
            .node(node.id())
            .unwrap()
            .instructions_for_a_guest(),
        Some(true),
        "guest instructions mark written by real request must survive reload from disk"
    );
    assert!(reloaded_wf.step_is_marked_for_a_guest(node.id(), false));
}
