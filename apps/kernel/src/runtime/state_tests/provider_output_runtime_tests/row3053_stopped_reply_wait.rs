// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
                    .with_alias("writer".to_owned())
                    .with_parent_agent_id(parent.id()),
            )
            .unwrap();
        let recipient = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("reader".to_owned())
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
                "ask reader for findings",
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
            recipient_alias: "reader".to_owned(),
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
async fn row3053_usage_limit_reaches_owner_after_only_reply_waiters_were_told() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.user_config.agents.usage_limit_resume = Some(crate::config::UsageLimitResume::Ask);
    let f = PeerReplyFixture::start("row3053-usage-limit", &config).await;
    // No parent to notify. The only sender is also the pending reply's waiter.
    let owned = &f.runtime.owned;
    owned
        .agent_store
        .set_parent_agent(&f.recipient, None)
        .unwrap();
    let (_, prompt) = f.send_reply_request().await;
    let run = owned
        .provider_store
        .get_run_for_agent(&f.room, &f.recipient)
        .unwrap();
    let reason = "Usage limit reached";
    let failure = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::UsageLimit,
        true,
        reason,
    );
    owned
        .parent_failure_escalation_grace_ms
        .store(1000, std::sync::atomic::Ordering::Relaxed);
    tokio::time::pause();
    let ended = f
        .runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            &f.room,
            run.id(),
            reason,
            false,
            Some(&prompt),
            None,
            Some(failure),
        )
        .await
        .unwrap();
    assert!(ended);
    let notices: Vec<_> = inbox_of(&f.runtime, &f.room, &f.asker)
        .into_iter()
        .filter(|event| event.kind == "message_turn_failed")
        .collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].source_id, f.recipient);
    assert_eq!(notices[0].payload["wait_alive"], true);
    assert!(turn_failed_owner_notices(&f.runtime, &f.room).is_empty());

    let recipient = owned.agent_store.get_agent(&f.recipient).unwrap();
    let stop = recipient
        .usage_limit_stop()
        .expect("the failed turn records its usage stop");
    assert_eq!(stop.prompt_id, prompt);
    assert_eq!(stop.state, crate::agent::UsageLimitStopState::Asking);
    assert_eq!(recipient.parent_agent_id(), None);
    // Delivery acknowledges this information without the waiter taking any action.
    assert_eq!(notices[0].state, "acknowledged");
    let session = owned.session_store.get_session(&f.room).unwrap();
    assert!(owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.recipient)
        .is_none());
    assert!(session
        .queued_prompts_for_agent(&f.recipient)
        .is_none_or(|q| q.is_empty()));

    // Let the escalation task register its timer, then pass the grace period.
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    tokio::task::yield_now().await;
    let escalated = turn_failed_owner_notices(&f.runtime, &f.room);
    assert_eq!(escalated.len(), 1);
    assert_eq!(escalated[0].agent_id, f.recipient);
    let agent = owned.agent_store.get_agent(&f.recipient).unwrap();
    let account = owned.account_label(&agent, run.account_profile());
    assert_eq!(
        escalated[0].body.as_deref(),
        Some(format!("Usage is over on {account}.").as_str())
    );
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

#[tokio::test]
async fn row3053_plain_event_turn_without_reply_still_ends_cancelled() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-plain-turn", &config).await;

    let sent = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.asker_token,
            "chariox.send_agent_message",
            serde_json::json!({
                "agent": f.recipient,
                "origin_prompt_id": f.asker_prompt_id,
                "message": "FYI only, no reply needed.",
                "urgent": true,
                "reply_requested": false,
            }),
        )
        .await
        .unwrap();
    assert!(sent.ok, "{:?}", sent.payload);
    let msg = inbox_of(&f.runtime, &f.room, &f.recipient)
        .into_iter()
        .find(|event| event.kind == "message" && event.source_id == f.asker)
        .expect("plain message reached recipient");
    let prompt_id = msg.prompt_id.expect("urgent plain message started a turn");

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
            Some(&prompt_id),
            None,
            Some(verification_required()),
        )
        .await
        .unwrap();
    assert!(ended);

    let recipient_task = f
        .runtime
        .owned
        .durable_state_store
        .agent_task(&prompt_id)
        .unwrap()
        .expect("plain event task exists");
    assert_eq!(
        recipient_task.state,
        ExecutionState::Cancelled,
        "an ordinary event turn that owes nobody a reply must still end Cancelled: {recipient_task:?}"
    );
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.router);
}

#[tokio::test]
async fn row3053_no_stop_notice_when_recipient_moved_on_before_delivery() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-moved-on", &config).await;
    f.runtime
        .owned
        .goal_continuation_retry_base_ms
        .store(3_600_000, std::sync::atomic::Ordering::Relaxed);

    // Part A: retryable StreamEnded triggers automatic repeat -> asker hears NO stop notice
    // and NO source_lost; when the repeat completes, asker gets the answer once.
    let (seq, reply_prompt) = f.send_reply_request().await;
    let reply_source = format!("agent-event-{}-{seq}", f.recipient);
    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.recipient)
        .unwrap();
    let retryable_stream_end = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::StreamEnded,
        true,
        "The provider stopped responding mid-turn.",
    );
    let ended = f
        .runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            &f.room,
            run.id(),
            &retryable_stream_end.reason.clone(),
            false,
            Some(&reply_prompt),
            None,
            Some(retryable_stream_end),
        )
        .await
        .unwrap();
    assert!(ended);
    f.runtime.sweep_agent_lifecycle().await.unwrap();

    let asker_events = inbox_of(&f.runtime, &f.room, &f.asker);
    assert!(
        asker_events.is_empty(),
        "automatic repeat must send neither stop notice nor source_lost: {asker_events:?}"
    );

    // Promote (if still queued) and finish the repeat prompt -> asker gets the answer once.
    let repeat_id = format!("{}{reply_prompt}", crate::app::TURN_REPEAT_PREFIX);
    let was_queued = {
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        if let Some(queued) = f
            .runtime
            .owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session, &f.recipient)
        {
            assert_eq!(queued.id(), repeat_id);
            true
        } else {
            let active = f
                .runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &f.recipient)
                .expect("repeat prompt was queued or already promoted to active");
            assert_eq!(active.id(), repeat_id);
            false
        }
    };
    if was_queued {
        f.runtime
            .resume_idle_agent_trigger_queue(&f.room, &f.recipient)
            .unwrap();
    }
    complete_resumed_turn(&f.runtime, &f.room, &f.recipient, "answer from auto repeat").await;
    f.runtime.sweep_agent_lifecycle().await.unwrap();

    let all_asker = inbox_of(&f.runtime, &f.room, &f.asker);
    let replies: Vec<_> = all_asker
        .iter()
        .filter(|event| event.source_id == reply_source)
        .cloned()
        .collect();
    assert_eq!(
        replies.len(),
        1,
        "expected 1 reply for {reply_source}; asker={all_asker:?}; recipient_tasks={:?}; recipient_inbox={:?}",
        f.runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&f.room), Some(&f.recipient))
            .unwrap(),
        inbox_of(&f.runtime, &f.room, &f.recipient)
    );
    assert_eq!(replies[0].kind, "source_completed");
    assert_eq!(
        replies[0].payload["public_answer"]["excerpt"],
        "answer from auto repeat"
    );

    // Part B: if a pending stop notice (`wait_alive: true`) sits undelivered in asker's inbox
    // and recipient already resumed before delivery, deliver_agent_inbox expires it without
    // delivering it to the asker.
    let mut stale_notice = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.asker,
        &f.recipient,
        "turn-failed-stale-before-delivery",
        crate::runtime::state::failed_turn_told::MESSAGE_TURN_FAILED,
        serde_json::json!({
            "agent_id": f.recipient,
            "room_id": f.room,
            "prompt_id": reply_prompt,
            "agent_task_id": reply_source,
            "wait_alive": true,
            "resumable": true,
            "note": "reader stopped (Verification Required) and can be resumed with `agent resume reader`; your reply wait stays open until it continues.",
        }),
    );
    stale_notice.urgent = true;
    let crate::durable_state::agent_lifecycle::Outcome::Event(stale) = f
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Occur(
            stale_notice,
        ))
        .unwrap()
    else {
        panic!("stale notice inserted");
    };
    f.runtime
        .deliver_agent_inbox(&f.room, &f.asker)
        .await
        .unwrap();
    let after = inbox_of(&f.runtime, &f.room, &f.asker)
        .into_iter()
        .find(|event| event.sequence == stale.sequence)
        .expect("stale notice row exists");
    assert_eq!(
        after.state, "expired",
        "undelivered stop notice must expire once recipient already moved on: {after:?}"
    );
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.router);
}

#[tokio::test]
async fn row3053_intentional_stop_and_agent_cancel_end_wait_at_once() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;

    // Part A: Person's Stop (TurnOutcome::cancelled()) ends the wait at once with
    // "was stopped, no answer will come" (not "gone").
    {
        let f = PeerReplyFixture::start("row3053-person-stop", &config).await;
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
                "Stopped by you",
                false,
                Some(&reply_prompt),
                None,
                Some(crate::provider::TurnOutcome::cancelled()),
            )
            .await
            .unwrap();
        assert!(ended);
        f.runtime.sweep_agent_lifecycle().await.unwrap();

        let asker_events = inbox_of(&f.runtime, &f.room, &f.asker);
        let replies: Vec<_> = asker_events
            .iter()
            .filter(|event| event.source_id == reply_source)
            .collect();
        assert_eq!(
            replies.len(),
            1,
            "person Stop must end the reply wait at once: {asker_events:?}"
        );
        assert_eq!(replies[0].kind, "source_lost");
        assert_eq!(replies[0].payload["public_answer"]["kind"], "no_answer");
        let reason = replies[0].payload["public_answer"]["reason"]
            .as_str()
            .unwrap_or_default();
        assert!(
            reason.contains("was stopped")
                && reason.contains("no answer will come")
                && !reason.to_lowercase().contains("gone"),
            "person Stop must say 'was stopped, no answer will come', not gone: {replies:?}"
        );
        assert!(
            f.runtime
                .owned
                .durable_state_store
                .agent_registrations(&f.asker_prompt_id)
                .unwrap()
                .iter()
                .all(|r| !r.live),
            "asker registration must be closed after Stop"
        );
        f.runtime.shutdown_cleanup().await.unwrap();
        drop(f.router);
    }
}

#[tokio::test]
async fn row3053_agent_resume_cancel_ends_wait_at_once() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;

    // After a provider error puts B in Blocked, `agent resume cancel` ends the wait
    // at once with "was stopped, no answer will come" (not "gone").
    {
        let f = PeerReplyFixture::start("row3053-agent-cancel", &config).await;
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

        let agent_b = f.runtime.owned.agent_store.get_agent(&f.recipient).unwrap();
        f.runtime
            .resolve_blocked_task_command(&agent_b, Some(&f.asker), UsageLimitStopAction::Cancel)
            .await
            .expect("agent resume cancel must succeed on blocked reply task");
        f.runtime.sweep_agent_lifecycle().await.unwrap();

        let asker_events = inbox_of(&f.runtime, &f.room, &f.asker);
        let replies: Vec<_> = asker_events
            .iter()
            .filter(|event| event.source_id == reply_source)
            .collect();
        assert_eq!(
            replies.len(),
            1,
            "agent resume cancel must end the reply wait at once: {asker_events:?}"
        );
        assert_eq!(replies[0].kind, "source_lost");
        assert_eq!(replies[0].payload["public_answer"]["kind"], "no_answer");
        let reason = replies[0].payload["public_answer"]["reason"]
            .as_str()
            .unwrap_or_default();
        assert!(
            reason.contains("was stopped")
                && reason.contains("no answer will come")
                && !reason.to_lowercase().contains("gone"),
            "agent cancel must say 'was stopped, no answer will come', not gone: {replies:?}"
        );
        f.runtime.shutdown_cleanup().await.unwrap();
        drop(f.router);
    }
}

#[tokio::test]
async fn row3053_waiter_deadline_still_ends_wait_while_recipient_stopped() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-deadline", &config).await;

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

    // Asker yields on its still-live reply registration with its own deadline.
    let reg = f
        .runtime
        .owned
        .durable_state_store
        .agent_registrations(&f.asker_prompt_id)
        .unwrap()
        .into_iter()
        .find(|r| r.source_id == reply_source && r.live)
        .expect("reply registration stays live");
    let now = crate::session::unix_epoch_ms();
    let deadline_ms = now + 5_000;
    let cursor = inbox_of(&f.runtime, &f.room, &f.asker)
        .last()
        .map_or(0, |e| e.sequence);
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Yield {
            task: f.asker_prompt_id.clone(),
            prompt: f.asker_prompt_id.clone(),
            registrations: vec![reg.id.clone()],
            cursor,
            reason: "wait for reader".into(),
            deadline: Some(deadline_ms),
            now,
        })
        .unwrap();
    let asker_run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.asker)
        .unwrap();
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Settle {
            room: f.room.clone(),
            agent: f.asker.clone(),
            prompt: f.asker_prompt_id.clone(),
            run: asker_run.id().to_owned(),
            has_answer: false,
            cancelled: false,
            now: now + 1,
        })
        .unwrap();
    assert_eq!(
        f.runtime
            .owned
            .durable_state_store
            .agent_task(&f.asker_prompt_id)
            .unwrap()
            .unwrap()
            .state,
        ExecutionState::Waiting
    );

    // Once asker's own deadline passes, Sweep ends the wait with deadline_reached.
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Sweep {
            now: deadline_ms + 1,
            busy_recipients: vec![],
            vault_wait_recipients: vec![],
            held_work: vec![],
        })
        .unwrap();
    let asker_events = inbox_of(&f.runtime, &f.room, &f.asker);
    let timeout_event = asker_events
        .iter()
        .find(|e| e.kind == "deadline_reached")
        .expect("waiting agent's own deadline must still end its wait");
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Ack {
            room: f.room.clone(),
            agent: f.asker.clone(),
            sequence: timeout_event.sequence,
            handled: false,
            now: deadline_ms + 2,
            reader: None,
        })
        .unwrap();
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Sweep {
            now: deadline_ms + 3,
            busy_recipients: vec![],
            vault_wait_recipients: vec![],
            held_work: vec![],
        })
        .unwrap();
    let asker_task = f
        .runtime
        .owned
        .durable_state_store
        .agent_task(&f.asker_prompt_id)
        .unwrap()
        .unwrap();
    assert_eq!(asker_task.state, ExecutionState::Done);
    assert!(asker_task.wait.is_none());
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.router);
}

#[tokio::test]
async fn row3053_old_stopped_agents_after_update_send_no_wave() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-old-db-upgrade", &config).await;

    // Seed a pre-update state: an old unsettled reply-requested message (`state = "accepted"`),
    // recipient sitting in AgentState::Error with an old Blocked task, and asker with an empty
    // inbox (nothing newly failed on this boot).
    let (seq, reply_prompt) = f.send_reply_request().await;
    let reply_source = format!("agent-event-{}-{seq}", f.recipient);
    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.recipient)
        .unwrap();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.recipient, Some(run.id()))
        .unwrap();
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Block {
            task: reply_prompt.clone(),
            prompt: reply_prompt.clone(),
            reason: "Old provider error from before upgrade".into(),
        })
        .unwrap();
    f.runtime
        .owned
        .agent_store
        .set_agent_state(&f.recipient, crate::agent::AgentState::Error)
        .unwrap();
    assert!(
        inbox_of(&f.runtime, &f.room, &f.asker).is_empty(),
        "pre-upgrade baseline has no new events in asker inbox"
    );

    let (room, asker, recipient, worktree) = (
        f.room.clone(),
        f.asker.clone(),
        f.recipient.clone(),
        f._worktree,
    );
    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.runtime);
    drop(f.router);

    // Boot updated kernel against the existing DB containing old stopped rows.
    let app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    );
    let runtime = router.runtime_state();
    // Simulate restored Error state for the long-stopped agent and run recovery + sweeps.
    runtime
        .owned
        .agent_store
        .set_agent_state(&recipient, crate::agent::AgentState::Error)
        .unwrap();
    let _ = runtime.recover_durable_runtime_after_restart().await;
    runtime.sweep_agent_lifecycle().await.unwrap();
    runtime.sweep_agent_lifecycle().await.unwrap();

    let asker_events = inbox_of(&runtime, &room, &asker);
    assert!(
        asker_events.is_empty(),
        "old long-stopped agents with open answers must NOT send a wave of messages after update (reply_source={reply_source}): {asker_events:?}"
    );
    runtime.shutdown_cleanup().await.unwrap();
    drop(router);
    drop(worktree);
}

#[tokio::test]
async fn row3053_failed_remote_repeat_submit_does_not_rebind_or_orphan_reply_wait() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-failed-remote-repeat", &config).await;

    let (seq, reply_prompt) = f.send_reply_request().await;
    let reply_source = format!("agent-event-{}-{seq}", f.recipient);
    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.recipient)
        .unwrap();
    let completed = {
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        f.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &f.recipient)
            .expect("recipient has active reply prompt")
    };
    assert_eq!(completed.id(), reply_prompt);

    // Clear the active prompt slot so `repeats_unanswered_leased_turn` attempts to submit
    // a remote repeat, which returns `Ok(None)` because the recipient is not leased.
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.recipient, Some(run.id()))
        .unwrap();
    let retryable_stream_end = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::StreamEnded,
        true,
        "The provider stopped responding mid-turn.",
    );
    let repeated = f
        .runtime
        .repeats_unanswered_leased_turn(
            &f.room,
            &f.recipient,
            &completed,
            run.id(),
            Some(&retryable_stream_end),
        )
        .unwrap();
    assert!(
        !repeated,
        "non-leased recipient must not report remote repeat queued"
    );

    let repeat_id = format!("{}{reply_prompt}", crate::app::TURN_REPEAT_PREFIX);
    assert!(
        f.runtime
            .owned
            .durable_state_store
            .agent_task(&repeat_id)
            .unwrap()
            .is_none(),
        "withdrawn repeat task must not remain in ledger"
    );
    let orig_task = f
        .runtime
        .owned
        .durable_state_store
        .agent_task(&reply_prompt)
        .unwrap()
        .expect("original reply task still exists");
    assert!(
        f.runtime
            .owned
            .durable_state_store
            .agent_task_owes_reply(&orig_task)
            .unwrap(),
        "original reply task must still own its reply obligation after failed remote repeat submit (source={reply_source})"
    );
    // Settling the original task afterwards must still deliver the answer to the asker.
    record_final_answer(
        &f.runtime,
        &f.room,
        &f.recipient,
        run.id(),
        &reply_prompt,
        "answer after failed remote repeat",
    );
    let settlement = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.recipient, &completed, run.id(), false)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(settlement, &completed)
        .await
        .unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let replies: Vec<_> = inbox_of(&f.runtime, &f.room, &f.asker)
        .into_iter()
        .filter(|event| event.source_id == reply_source && event.kind == "source_completed")
        .collect();
    assert_eq!(
        replies.len(),
        1,
        "original reply wait must still deliver once after failed remote repeat submit: {replies:?}"
    );

    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.router);
}

#[tokio::test]
async fn row3053_error_recipient_without_blocked_reply_task_retires_reply_wait() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-error-no-blocked-task", &config).await;

    // Put recipient in AgentState::Error with NO Blocked task owing a reply FIRST
    // (simulating a permanent startup error or a reply_requested message queued for
    // an already-errored agent), then queue a reply-requested message to it.
    f.runtime
        .owned
        .agent_store
        .set_agent_state(&f.recipient, crate::agent::AgentState::Error)
        .unwrap();
    let sent = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &f.asker_token,
            "chariox.send_agent_message",
            serde_json::json!({
                "agent": f.recipient,
                "origin_prompt_id": f.asker_prompt_id,
                "message": "Queued question for already-errored agent without a blocked task.",
                "urgent": false,
                "reply_requested": true,
            }),
        )
        .await
        .unwrap();
    assert!(sent.ok, "{:?}", sent.payload);
    let msg = inbox_of(&f.runtime, &f.room, &f.recipient)
        .into_iter()
        .find(|event| {
            event.kind == "message" && event.source_id == f.asker && event.reply_requested
        })
        .expect("reply-requested message queued for recipient");
    let reply_source = format!("agent-event-{}-{}", f.recipient, msg.sequence);

    f.runtime.sweep_agent_lifecycle().await.unwrap();

    let asker_events = inbox_of(&f.runtime, &f.room, &f.asker);
    let lost: Vec<_> = asker_events
        .iter()
        .filter(|event| event.source_id == reply_source && event.kind == "source_lost")
        .collect();
    assert_eq!(
        lost.len(),
        1,
        "Error recipient with no Blocked reply task must retire unsettled reply wait: {asker_events:?}"
    );
    assert!(
        f.runtime
            .owned
            .durable_state_store
            .agent_registrations(&f.asker_prompt_id)
            .unwrap()
            .iter()
            .all(|r| !r.live),
        "asker reply registration must be closed when Error recipient has no resumable Blocked task"
    );

    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.router);
}

#[tokio::test]
async fn row3053_guest_marked_recipient_failure_marks_message_turn_failed_for_a_guest() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let f = PeerReplyFixture::start("row3053-guest-failed-turn", &config).await;
    let (_, prompt_id) = f.send_reply_request().await;

    // A guest writes into the recipient's task while the recipient itself is an owner's agent.
    f.runtime
        .note_someone_writes(
            &f.room,
            &f.recipient,
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("mark recipient turn for a guest");
    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.recipient)
        .expect("recipient run");
    let reason = "Usage limit reached";
    let failure = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::UsageLimit,
        true,
        reason,
    );
    let ended = f
        .runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            &f.room,
            run.id(),
            reason,
            false,
            Some(&prompt_id),
            None,
            Some(failure),
        )
        .await
        .unwrap();
    assert!(ended, "recipient turn must fail cleanly");

    let asker_events = inbox_of(&f.runtime, &f.room, &f.asker);
    let failed = asker_events
        .iter()
        .find(|event| event.kind == "message_turn_failed" && event.source_id == f.recipient)
        .expect("asker must receive message_turn_failed from unsettled_reply_waiters loop");
    assert_eq!(
        failed.payload["for_a_guest"], true,
        "row 3053 message_turn_failed must carry for_a_guest=true: {failed:?}"
    );
    assert!(
        f.runtime.is_from_a_guests_agent(failed),
        "message_turn_failed must be recognized as guest-originated"
    );
    assert_eq!(
        failed.state, "pending",
        "guest-marked message_turn_failed must not steer asker's running owner turn: {failed:?}"
    );

    f.runtime.shutdown_cleanup().await.unwrap();
    drop(f.router);
}
