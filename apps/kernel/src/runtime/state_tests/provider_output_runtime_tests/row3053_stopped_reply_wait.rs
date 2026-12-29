//! Row 3053: when an agent's turn stops with a provider error (such as Verification Required),
//! agents waiting on `reply_requested: true` learn it stopped, why in one plain sentence, and
//! that it can be resumed — never `"gone"` — their wait stays alive across sweeps and restarts,
//! and once `agent resume` runs they get the answer once. `"Gone"` is said only when the
//! recipient really is archived or deleted, with no new notice to the person.
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, InboxEvent};
use crate::local::UsageLimitStopAction;

const VERIFICATION_REQUIRED: &str = "Verification Required";

fn verification_required() -> crate::provider::TurnOutcome {
    crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::Other,
        false,
        VERIFICATION_REQUIRED,
    )
}

fn turn_failed_owner_notices(
    runtime: &KernelRuntimeState,
    room: &str,
) -> Vec<crate::durable_state::StoredNotice> {
    let owner = runtime
        .owned
        .session_store
        .get_session(room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    runtime
        .owned
        .durable_state_store
        .person_inbox_state(&owner, crate::session::unix_epoch_ms())
        .unwrap()
        .notices
        .into_iter()
        .filter(|notice| notice.card_id.starts_with("turn_failed_"))
        .collect()
}

fn inbox_of(runtime: &KernelRuntimeState, room: &str, agent: &str) -> Vec<InboxEvent> {
    runtime
        .owned
        .durable_state_store
        .agent_inbox(room, agent, 0)
        .unwrap()
}

fn assert_not_gone_and_wait_alive(
    runtime: &KernelRuntimeState,
    room: &str,
    asker: &str,
    asker_task_id: &str,
    recipient: &str,
    recipient_alias: &str,
    reply_source: &str,
) {
    let events = inbox_of(runtime, room, asker);
    assert!(
        events.iter().all(|event| {
            event.kind != "source_lost"
                && event.payload["public_answer"]["kind"] != "delegate_gone"
                && !event
                    .payload
                    .to_string()
                    .to_lowercase()
                    .contains("delegate_gone")
        }),
        "waiting agent must never be told recipient is gone on a provider error: {events:?}"
    );
    let notices: Vec<_> = events
        .iter()
        .filter(|event| event.kind == "message_turn_failed" && event.source_id == recipient)
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "waiting agent must get one stopped notice explaining why and that recipient can be resumed: {events:?}"
    );
    let notice = notices[0];
    assert!(notice.urgent, "stopped notice wakes the waiting agent");
    assert_eq!(
        notice.payload["resumable"],
        serde_json::Value::Bool(true),
        "stopped notice must mark recipient resumable: {notice:?}"
    );
    assert_eq!(
        notice.payload["wait_alive"],
        serde_json::Value::Bool(true),
        "stopped notice must mark reply wait alive: {notice:?}"
    );
    let text = notice.payload["note"]
        .as_str()
        .or_else(|| notice.payload["summary"].as_str())
        .unwrap_or_default();
    assert!(
        text.contains(recipient_alias)
            && text.contains("stopped")
            && text.contains(VERIFICATION_REQUIRED)
            && text.contains("resumed")
            && !text.to_lowercase().contains("gone")
            && !text.contains('\n'),
        "waiting agent must read one plain sentence naming recipient, stopped, why, resumable, and never gone: {text:?}"
    );

    // Waiting agent's reply obligation and live registration stay alive.
    let asker_task = runtime
        .owned
        .durable_state_store
        .agent_task(asker_task_id)
        .unwrap()
        .expect("asker task exists");
    assert!(
        asker_task.obligations.iter().any(|o| o.kind == "reply"
            && o.resource_id.as_deref() == Some(reply_source)
            && o.status == "open"),
        "asker's reply obligation must stay open: {:?}",
        asker_task.obligations
    );
    let regs = runtime
        .owned
        .durable_state_store
        .agent_registrations(asker_task_id)
        .unwrap();
    assert!(
        regs.iter().any(|r| r.source_id == reply_source && r.live),
        "asker's reply registration must stay live: {regs:?}"
    );

    // Recipient's task stays Blocked (resumable), and no new person notice is written.
    let recipient_task = runtime
        .owned
        .durable_state_store
        .agent_task(reply_source)
        .unwrap()
        .expect("recipient task exists");
    assert_eq!(
        recipient_task.state,
        ExecutionState::Blocked,
        "provider-error turn owing a reply must stay Blocked for agent resume: {recipient_task:?}"
    );
    assert!(
        turn_failed_owner_notices(runtime, room).is_empty(),
        "must not write a new person notice when recipient stops resumable"
    );
}

fn record_final_answer(
    runtime: &KernelRuntimeState,
    room: &str,
    agent: &str,
    run_id: &str,
    prompt_id: &str,
    answer: &str,
) {
    runtime
        .owned
        .write_operational_history_entry_with_context(
            &crate::history::SessionHistoryEntry::provider_output(
                room,
                run_id,
                Some(agent),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                None,
                answer.to_owned(),
            ),
            crate::history::HistoryEventTurnContext {
                session_id: Some(room.to_owned()),
                agent_id: Some(agent.to_owned()),
                provider_run_id: Some(run_id.to_owned()),
                prompt_id: Some(prompt_id.to_owned()),
                turn_id: Some(prompt_id.to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
}

struct PeerReplyFixture {
    router: crate::runtime::router::CommandRouter,
    runtime: KernelRuntimeState,
    room: String,
    asker: String,
    asker_prompt_id: String,
    asker_token: String,
    recipient: String,
    recipient_alias: String,
    _worktree: crate::test_support::TestWorktree,
}

impl PeerReplyFixture {
    async fn start(label: &str, config: &crate::config::DaemonConfig) -> Self {
        let worktree = crate::test_support::TestWorktree::new(label);
        let mut app = crate::test_support::bootstrap_authenticated_app(config.clone()).unwrap();
        let (session, parent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "row3053-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();

        let asker = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("mailgoogle".to_owned())
                    .with_parent_agent_id(parent.id()),
            )
            .unwrap();
        let recipient = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("agy4".to_owned())
                    .with_parent_agent_id(parent.id()),
            )
            .unwrap();

        let asker_run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "default",
                )
                .with_agent_id(asker.id()),
            )
            .unwrap();
        app.launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(recipient.id()),
        )
        .unwrap();

        let crate::session::PromptSubmissionOutcome::Started {
            prompt: asker_prompt,
        } = app
            .submit_prompt(
                session.id(),
                attachment.id(),
                Some(asker.id()),
                "ask agy4 for findings",
                Vec::new(),
            )
            .unwrap()
        else {
            panic!("asker starts its turn");
        };
        let asker_token = asker_run
            .runtime_mcp_auth_token()
            .expect("asker token")
            .to_owned();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        runtime
            .owned
            .ensure_agent_task(
                session.id(),
                asker.id(),
                &asker_prompt,
                Some(asker_run.id()),
            )
            .unwrap();
        Self {
            router,
            runtime,
            room: session.id().to_owned(),
            asker: asker.id().to_owned(),
            asker_prompt_id: asker_prompt.id().to_owned(),
            asker_token,
            recipient: recipient.id().to_owned(),
            recipient_alias: "agy4".to_owned(),
            _worktree: worktree,
        }
    }

    async fn send_reply_request(&self) -> (u64, String) {
        let sent = self
            .runtime
            .dispatch_authenticated_runtime_tool_call(
                &self.asker_token,
                "chariox.send_agent_message",
                serde_json::json!({
                    "agent": self.recipient,
                    "origin_prompt_id": self.asker_prompt_id,
                    "message": "Please verify the release build.",
                    "urgent": true,
                    "reply_requested": true,
                }),
            )
            .await
            .unwrap();
        assert!(sent.ok, "{:?}", sent.payload);
        let msg = inbox_of(&self.runtime, &self.room, &self.recipient)
            .into_iter()
            .find(|event| {
                event.kind == "message" && event.source_id == self.asker && event.reply_requested
            })
            .expect("reply-requested message reached recipient");
        let prompt_id = msg
            .prompt_id
            .expect("urgent message started recipient turn");
        (msg.sequence, prompt_id)
    }
}

async fn complete_resumed_turn(
    runtime: &KernelRuntimeState,
    room: &str,
    recipient: &str,
    answer: &str,
) {
    let session = runtime.owned.session_store.get_session(room).unwrap();
    let resumed_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, recipient)
        .expect("resumed turn must be active after agent resume");
    let run = runtime
        .owned
        .provider_store
        .get_run_for_agent(room, recipient)
        .expect("recipient has a provider run");
    record_final_answer(
        runtime,
        room,
        recipient,
        run.id(),
        resumed_prompt.id(),
        answer,
    );
    runtime
        .owned
        .complete_local_prompt_without_advance(room, recipient, Some(run.id()))
        .unwrap();
    let settlement = runtime
        .owned
        .settle_agent_task(room, recipient, &resumed_prompt, run.id(), false)
        .unwrap();
    runtime
        .finish_agent_task_settlement(settlement, &resumed_prompt)
        .await
        .unwrap();
}

#[tokio::test]
async fn row3053_provider_error_keeps_reply_wait_alive_and_delivers_once_after_resume() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-same-kernel", &config).await;

    let (seq, reply_prompt) = f.send_reply_request().await;
    let reply_source = format!("agent-event-{}-{seq}", f.recipient);
    assert_eq!(reply_prompt, reply_source);

    // Recipient stops with a provider error (e.g. Verification Required).
    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.recipient)
        .unwrap();
    let ended = f
        .runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            &f.room,
            run.id(),
            VERIFICATION_REQUIRED,
            false,
            Some(&reply_prompt),
            None,
            Some(verification_required()),
        )
        .await
        .unwrap();
    assert!(ended);

    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert_not_gone_and_wait_alive(
        &f.runtime,
        &f.room,
        &f.asker,
        &f.asker_prompt_id,
        &f.recipient,
        &f.recipient_alias,
        &reply_source,
    );

    // Resume B via the real `agent resume` path.
    let agent_b = f.runtime.owned.agent_store.get_agent(&f.recipient).unwrap();
    f.runtime
        .resolve_blocked_task_command(&agent_b, None, UsageLimitStopAction::ResumeWhenBack)
        .await
        .expect("agent resume must succeed for provider-error stopped reply task");

    complete_resumed_turn(&f.runtime, &f.room, &f.recipient, "resumed findings").await;
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();

    let asker_events = inbox_of(&f.runtime, &f.room, &f.asker);
    let replies: Vec<_> = asker_events
        .iter()
        .filter(|event| event.source_id == reply_source)
        .collect();
    assert_eq!(
        replies.len(),
        1,
        "asker must get the reply exactly once after resume: {asker_events:?}"
    );
    assert_eq!(replies[0].kind, "source_completed");
    assert_eq!(
        replies[0].payload["public_answer"]["excerpt"],
        "resumed findings"
    );
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.router);
}

#[tokio::test]
async fn row3053_provider_error_reply_wait_survives_kernel_restart_before_resume() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-restart", &config).await;

    let (seq, reply_prompt) = f.send_reply_request().await;
    let reply_source = format!("agent-event-{}-{seq}", f.recipient);

    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.recipient)
        .unwrap();
    let ended = f
        .runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            &f.room,
            run.id(),
            VERIFICATION_REQUIRED,
            false,
            Some(&reply_prompt),
            None,
            Some(verification_required()),
        )
        .await
        .unwrap();
    assert!(ended);
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert_not_gone_and_wait_alive(
        &f.runtime,
        &f.room,
        &f.asker,
        &f.asker_prompt_id,
        &f.recipient,
        &f.recipient_alias,
        &reply_source,
    );

    let (room, asker, asker_prompt_id, recipient, recipient_alias, worktree) = (
        f.room.clone(),
        f.asker.clone(),
        f.asker_prompt_id.clone(),
        f.recipient.clone(),
        f.recipient_alias.clone(),
        f._worktree,
    );
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.runtime);
    drop(f.router);

    // Full kernel restart on the same durable state.
    let mut app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
    app.launch_provider(
        crate::provider::LaunchProviderRequest::new(
            &room, "dev-stub", "dev-stub", "default", "default",
        )
        .with_agent_id(&recipient),
    )
    .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    let _ = runtime.recover_durable_runtime_after_restart().await;
    runtime.sweep_agent_lifecycle().await.unwrap();

    assert_not_gone_and_wait_alive(
        &runtime,
        &room,
        &asker,
        &asker_prompt_id,
        &recipient,
        &recipient_alias,
        &reply_source,
    );

    let agent_b = runtime.owned.agent_store.get_agent(&recipient).unwrap();
    runtime
        .resolve_blocked_task_command(&agent_b, None, UsageLimitStopAction::ResumeWhenBack)
        .await
        .expect("agent resume must succeed after kernel restart");

    complete_resumed_turn(&runtime, &room, &recipient, "answer after restart").await;
    runtime.sweep_agent_lifecycle().await.unwrap();

    let asker_events = inbox_of(&runtime, &room, &asker);
    let replies: Vec<_> = asker_events
        .iter()
        .filter(|event| event.source_id == reply_source)
        .collect();
    assert_eq!(
        replies.len(),
        1,
        "asker must get the reply exactly once after restart + resume: {asker_events:?}"
    );
    assert_eq!(replies[0].kind, "source_completed");
    assert_eq!(
        replies[0].payload["public_answer"]["excerpt"],
        "answer after restart"
    );
    runtime.shutdown_cleanup().await.unwrap();
    drop(router);
    drop(worktree);
}

#[tokio::test]
async fn row3053_archived_recipient_still_reports_gone() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-archived", &config).await;

    let (seq, _reply_prompt) = f.send_reply_request().await;
    let reply_source = format!("agent-event-{}-{seq}", f.recipient);

    f.runtime.archive_agent_for_test(&f.recipient).unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();

    let asker_events = inbox_of(&f.runtime, &f.room, &f.asker);
    let replies: Vec<_> = asker_events
        .iter()
        .filter(|event| event.source_id == reply_source)
        .collect();
    assert_eq!(replies.len(), 1, "{asker_events:?}");
    assert_eq!(replies[0].kind, "source_lost");
    assert_eq!(replies[0].payload["public_answer"]["kind"], "delegate_gone");
    assert_eq!(
        replies[0].payload["public_answer"]["delegate_id"],
        f.recipient
    );
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.router);
}
