use super::super::leased_worker_route_tests::{leased_home, LEASED_AGENT};
use super::super::provider_turn_admission::provider_memory_wait_reason;
use crate::agent_move::AgentMoveStore;
use crate::app::{
    DaemonApp, KernelPreparedPromptSubmission, KernelSessionService, RemoteLeaseRuntime,
};
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::config::DaemonConfig;
use crate::history::SessionHistoryEntryKind;
use crate::runtime::projection::{agent_state_label, AgentWaitKind};
use crate::runtime::router::CommandRouter;
use crate::session::{PromptOrigin, PromptQueueItem, PromptStatus, PromptSubmissionOutcome};
use crate::transport::relay_peer::{RelayAgentExecutionProfile, RemoteGitTurnContext};
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::sync::Mutex;

#[tokio::test]
async fn row2907_missing_pre_boot_leased_agent_returns_move_recovery_wait_instead_of_not_found() {
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    config.remote_lease_capacity = Some(4);
    let move_root = config.private_runtime_state_root().join("agent-moves");

    // First boot: create a leased agent on this worker so its durable binding is persisted.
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

    // Cut the worker's move target record in half and reboot into KernelRuntimeState.
    let seed = AgentMoveStore::open(move_root);
    let record_path = seed.artifact_root("moved-op").with_extension("target.json");
    std::fs::write(&record_path, b"{\"truncated\":").unwrap();

    let app = DaemonApp::bootstrap(config).unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let worker = router.runtime_state();

    // Submitting a prompt to the pre-boot leased agent must return a plain-word wait error
    // (never LeasedAgentNotFound, which would trigger a binding refresh on home).
    let refused = worker
        .submit_relay_leased_prompt(
            &pre_boot_leased.id,
            RelayAgentExecutionProfile {
                provider: pre_boot_leased.provider.clone(),
                account_profile: pre_boot_leased.account_profile.clone(),
                model: pre_boot_leased.model.clone(),
                effort: pre_boot_leased.effort.clone(),
                service_tier: None,
            },
            None,
            "hello traveller",
            "",
            Vec::new(),
            None,
            Some(RemoteGitTurnContext {
                home_session_id: "home-room".into(),
                home_agent_id: "traveller".into(),
                home_prompt_id: "home-prompt-1".into(),
                home_turn_id: "home-prompt-1".into(),
                source_attachment_id: None,
                workspace_live_sync_mode: None,
                prompt_origin: None,
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                prompt_summary: "hello traveller".into(),
            }),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            Default::default(),
        )
        .await
        .expect_err(
            "pre-boot leased agent must be held while worker target move record is unreadable",
        );
    let why = provider_memory_wait_reason(&refused)
        .expect("worker must tell home to keep the message waiting, not LeasedAgentNotFound");
    assert!(why.contains("unreadable move record"), "{why}");
    assert!(why.contains("kept"), "{why}");
    assert!(why.contains("restart"), "{why}");
    assert!(
        !why.contains(".json") && !why.contains('/'),
        "no filenames in user text: {why}"
    );
}

#[tokio::test]
async fn row2907_held_local_agent_shows_plain_reason_in_conversation_and_status_and_resumes_after_repair(
) {
    let workspace = crate::test_support::TestWorktree::new("row2907-held-local-reason");
    let config = DaemonConfig::for_tests();
    let move_root = config.private_runtime_state_root().join("agent-moves");

    // First boot: create a Room and pre-existing agent ("own").
    let (session_id, agent_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(workspace.session_request())
            .unwrap();
        (session.id().to_string(), agent.id().to_string())
    };

    // Corrupt a move record so pre-existing agents are held on restart.
    let seed = AgentMoveStore::open(move_root.clone());
    let record_path = seed
        .artifact_root("unreadable-op")
        .with_extension("target.json");
    std::fs::write(&record_path, b"{").unwrap();

    // Reboot with damaged record and submit a message to the held agent.
    {
        let app = DaemonApp::bootstrap(config.clone()).unwrap();
        let attachment = {
            let session_store = app.session_state_store();
            let mut sessions = session_store.write();
            app.attachments_mut()
                .attach(
                    &mut sessions,
                    AttachRequest::new(
                        &session_id,
                        "client-1",
                        ClientCapabilityLevel::FullTerminal,
                    ),
                )
                .unwrap()
        };
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let state = router.runtime_state();
        let prompt = PromptQueueItem::new(
            "prompt-held-1",
            attachment.id(),
            &agent_id,
            "Are you there?",
            PromptStatus::Queued,
        );
        let submission = state
            .submit_prepared_prompt_with_queue_policy(
                KernelPreparedPromptSubmission {
                    session_id: session_id.clone(),
                    prompt,
                    force_queue: false,
                    refresh_projection: true,
                },
                true,
            )
            .await
            .unwrap();
        let queued_prompt = match submission.outcome {
            PromptSubmissionOutcome::Queued { prompt } => prompt,
            PromptSubmissionOutcome::Started { prompt } => {
                panic!("held agent must queue prompt, not start it: {prompt:?}")
            }
        };
        let wait = queued_prompt
            .launch_wait()
            .expect("queued prompt on held agent must carry a plain-word wait reason");
        assert!(wait.contains("unreadable move record"), "{wait}");
        assert!(wait.contains("kept"), "{wait}");
        assert!(wait.contains("restart the kernel"), "{wait}");
        assert!(wait.contains("Only new agents can work"), "{wait}");
        assert!(
            !wait.contains(".json") && !wait.contains('/'),
            "no filenames in wait text: {wait}"
        );

        // Status must show waiting with the reason, not idle.
        let session = state.owned.session_store.get_session(&session_id).unwrap();
        let agent = state.owned.agent_store.get_agent(&agent_id).unwrap();
        let activity_map = state.agent_activity_for_session(&session);
        let activity = activity_map
            .get(&agent_id)
            .expect("activity for held agent");
        assert!(
            activity.waiting,
            "held agent must report waiting=true: {activity:?}"
        );
        assert_eq!(agent_state_label(&agent, Some(activity)), "waiting");
        let waiting_on = activity
            .liveness
            .waiting_on
            .as_ref()
            .expect("held agent must expose liveness.waiting_on");
        assert_eq!(waiting_on.kind, AgentWaitKind::Declared);
        assert!(
            waiting_on.detail.contains("unreadable move record"),
            "waiting_on detail must explain the hold: {:?}",
            waiting_on.detail
        );

        // Agent's own conversation history must contain the plain-word notice.
        let history = state
            .owned
            .operational_history_store
            .load_session_history_entries(&session_id, Some(&agent_id))
            .unwrap();
        let notices: Vec<&str> = history
            .iter()
            .filter(|entry| entry.kind == SessionHistoryEntryKind::Notice)
            .map(|entry| entry.text.as_str())
            .collect();
        assert!(
            notices.iter().any(|text| {
                text.contains("unreadable move record")
                    && text.contains("kept")
                    && text.contains("restart the kernel")
                    && !text.contains(".json")
                    && !text.contains('/')
            }),
            "expected plain-word hold notice in agent conversation, got: {notices:?}"
        );
    }

    // Remove the damaged record and reboot: the stale move-recovery wait must clear so the
    // kept prompt is eligible for automatic restart queue promotion.
    std::fs::remove_file(&record_path).unwrap();
    let app = DaemonApp::bootstrap(config).unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let state = router.runtime_state();
    let idle_targets = state.durable_restart_idle_queue_agents(&BTreeSet::new());
    assert!(
        idle_targets.contains(&(session_id.clone(), agent_id.clone())),
        "repaired restart must promote the kept prompt automatically: {idle_targets:?}"
    );
}

#[tokio::test]
async fn row2907_remote_move_recovery_wait_keeps_prompt_and_shows_once_in_conversation_and_status()
{
    let home = leased_home("row2907-remote-wait").await;
    let original_binding = home
        .state
        .owned
        .agent_store
        .get_agent(&home.agent_id)
        .unwrap()
        .remote_execution()
        .cloned()
        .unwrap();
    let attachment = {
        let mut sessions = home.state.owned.session_store.write();
        home.state
            .owned
            .attachment_store
            .attach(
                &mut sessions,
                AttachRequest::new(
                    &home.session_id,
                    "client-home",
                    ClientCapabilityLevel::FullTerminal,
                ),
            )
            .unwrap()
    };

    let prompt = PromptQueueItem::new(
        "remote-held-1",
        attachment.id(),
        &home.agent_id,
        "Hello worker",
        PromptStatus::Queued,
    );
    let session = home.state.owned.session_snapshot(&home.session_id).unwrap();
    let submitted = home
        .state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(&session, prompt, false, true)
        .unwrap();
    let started = match submitted {
        PromptSubmissionOutcome::Started { prompt } => prompt,
        other => panic!("expected started prompt: {other:?}"),
    };
    home.state
        .owned
        .mirror_prompt_owner_agent_state(&home.session_id, &home.agent_id)
        .unwrap();

    let dispatch = crate::app::KernelRemotePromptDispatch {
        session_id: home.session_id.clone(),
        agent_id: home.agent_id.clone(),
        prompt_id: started.id().to_string(),
        worker_kernel_id: original_binding.worker_kernel_id.clone(),
        leased_agent_id: LEASED_AGENT.into(),
        relay_url: None,
        relay_token: None,
        source_attachment_id: attachment.id().to_string(),
        prompt: started.prompt().to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        workspace_live_sync_mode: None,
        prompt_origin: PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        workflow_context: None,
    };

    let reason = "This agent is paused because of an unreadable move record on worker. Your message is kept and will run once you restore the unreadable move record and restart the kernel there.";
    home.state
        .finish_remote_prompt_dispatch(
            dispatch.clone(),
            Err(
                super::super::provider_turn_admission::provider_memory_wait_error(
                    reason.to_string(),
                ),
            ),
        )
        .await
        .unwrap();

    // Lease coordinates stay intact (no binding overwrite); prompt is kept in queue with
    // launch_wait; status is waiting; notice is in conversation.
    let current_binding = home
        .state
        .owned
        .agent_store
        .get_agent(&home.agent_id)
        .unwrap()
        .remote_execution()
        .cloned()
        .expect("remote execution binding must stay present");
    assert_eq!(
        current_binding.worker_kernel_id,
        original_binding.worker_kernel_id
    );
    assert_eq!(
        current_binding.worker_machine_id,
        original_binding.worker_machine_id
    );
    assert_eq!(
        current_binding.execution_lease_id,
        original_binding.execution_lease_id
    );
    assert_eq!(
        current_binding.leased_agent_id,
        original_binding.leased_agent_id
    );
    let session = home.state.owned.session_snapshot(&home.session_id).unwrap();
    let queued = session
        .prompt_states()
        .get(&home.agent_id)
        .and_then(|s| s.queued_prompts().front())
        .expect("remote prompt must be kept in queue");
    assert_eq!(queued.id(), "remote-held-1");
    assert_eq!(queued.launch_wait(), Some(reason));

    let agent = home
        .state
        .owned
        .agent_store
        .get_agent(&home.agent_id)
        .unwrap();
    let activity_map = home.state.agent_activity_for_session(&session);
    let activity = activity_map.get(&home.agent_id).unwrap();
    assert!(activity.waiting);
    assert_eq!(agent_state_label(&agent, Some(activity)), "waiting");
    assert!(activity
        .liveness
        .waiting_on
        .as_ref()
        .is_some_and(|w| w.detail.contains("unreadable move record")));

    let count_notices = || {
        home.state
            .owned
            .operational_history_store
            .load_session_history_entries(&home.session_id, Some(&home.agent_id))
            .unwrap()
            .into_iter()
            .filter(|entry| {
                entry.kind == SessionHistoryEntryKind::Notice
                    && entry.text.contains("unreadable move record")
            })
            .count()
    };
    assert_eq!(
        count_notices(),
        1,
        "notice must appear once in agent conversation"
    );

    // Re-entering wait on a retry for the same prompt must not duplicate the conversation notice.
    let session = home.state.owned.session_snapshot(&home.session_id).unwrap();
    let _ = home
        .state
        .owned
        .prompt_state_owner
        .activate_next_queued_prompt_for_dispatch(&session, &home.agent_id, None)
        .unwrap();
    home.state
        .owned
        .mirror_prompt_owner_agent_state(&home.session_id, &home.agent_id)
        .unwrap();
    home.state
        .finish_remote_prompt_dispatch(
            dispatch,
            Err(
                super::super::provider_turn_admission::provider_memory_wait_error(
                    reason.to_string(),
                ),
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        count_notices(),
        1,
        "retry of the same held prompt must not duplicate the conversation notice"
    );
}
