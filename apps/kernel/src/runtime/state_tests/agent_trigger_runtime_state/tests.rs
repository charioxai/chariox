use super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt;
use super::*;

async fn schedule(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    repeat: AgentTriggerRepeat,
) -> AgentTrigger {
    let owner = runtime.owned.agent_store.get_agent(agent_id).unwrap();
    let response = runtime
        .create_agent_trigger(
            crate::local::CreateAgentTriggerRequest {
                session_id: session_id.into(),
                agent_id: agent_id.into(),
                source: crate::local::AgentTriggerSourceRequest::interval(60, repeat),
                busy_policy: Some(AgentTriggerBusyPolicy::Steer),
                prompt: Some("Keep this firing".into()),
            },
            owner.owner_user_id(),
        )
        .await
        .unwrap();
    let crate::local::LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = response else {
        panic!("expected trigger");
    };
    trigger
}

async fn wait_for_queued_firing(runtime: &KernelRuntimeState, session_id: &str, agent_id: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let session = runtime.owned.session_store.get_session(session_id).unwrap();
            let (_, queued) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, agent_id);
            if !queued.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("firing must stay queued while the provider lane is held");
}

#[tokio::test]
async fn trigger_steer_keeps_once_and_recurring_firings_until_local_delivery_succeeds() {
    for repeat in [AgentTriggerRepeat::Once, AgentTriggerRepeat::Every] {
        let (_worktree, runtime, session_id, agent_id, attachment_id, _, run_id) =
            runtime_with_active_prompt().await;
        let trigger = schedule(&runtime, &session_id, &agent_id, repeat).await;
        let held = runtime.provider_runtime_lanes.acquire(&run_id).await;
        let firing_runtime = runtime.clone();
        let due = trigger.next_run_at_ms();
        let firing = tokio::spawn(async move { firing_runtime.fire_due_agent_triggers(due).await });
        wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
        assert!(
            !firing.is_finished(),
            "must not report success before local acceptance"
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let (_, pending) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        assert!(
            runtime
                .owned
                .steer_queued_prompt(&session_id, &agent_id, &attachment_id, pending[0].id())
                .is_err(),
            "a second steer cannot consume an in-flight trigger firing"
        );
        runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &agent_id)
            .unwrap();
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(5), firing)
            .await
            .unwrap()
            .unwrap();
        let snapshot = runtime.owned.session_snapshot(&session_id).unwrap();
        let (active, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&snapshot, &agent_id);
        let retained = active
            .iter()
            .chain(queued.iter())
            .filter(|prompt| prompt.agent_trigger_id() == Some(trigger.id()))
            .count();
        assert_eq!(
            retained, 1,
            "a rejected steer must retain or resume the firing exactly once"
        );
        let durable = snapshot.durable_runtime_snapshot();
        let durable_count = usize::from(durable.active_prompt_for_agent(&agent_id).is_some())
            + durable
                .queued_prompts_for_agent(&agent_id)
                .map_or(0, |prompts| prompts.len());
        assert_eq!(
            durable_count, 1,
            "retained or resumed firing must be durable"
        );
        if repeat == AgentTriggerRepeat::Every {
            let trigger = &snapshot.agent_triggers()[0];
            assert_eq!(trigger.last_outcome(), Some(AgentTriggerOutcome::Queued));
            assert!(trigger.last_error().unwrap().contains("steer refused"));
        }
    }
}

#[tokio::test]
async fn trigger_steer_consumes_only_after_ack_even_if_the_original_turn_finishes() {
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        runtime_with_active_prompt().await;
    let request = crate::provider::LaunchProviderRequest::new(
        &session_id,
        "dev-stub",
        "slow-structured",
        "default",
        "model",
    )
    .with_agent_id(&agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        &run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "slow-ack".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime.owned.provider_run_projection.update(run);
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let state = runtime.clone();
    let due = trigger.next_run_at_ms();
    let firing = tokio::spawn(async move { state.fire_due_agent_triggers(due).await });
    wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !runtime
            .owned
            .provider_store
            .structured_prompt_io_in_flight(&run_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Submit command must reach the mailbox before completion");
    assert!(
        !firing.is_finished(),
        "a mailbox enqueue is not yet an acknowledgement"
    );
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &agent_id)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), firing)
        .await
        .unwrap()
        .unwrap();
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(active.is_none());
    assert!(
        queued.is_empty(),
        "accepted steering must not run again after completion"
    );
    assert!(session.agent_triggers().is_empty());
}

// MP-08/MP-09/MP-10: the steering intent is durable before the provider
// write, so a crash before the acknowledgement cannot replay the firing.
#[tokio::test]
async fn trigger_steer_intent_is_durable_before_acknowledgement_and_not_replayed_after_restart() {
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            durable_state_config("trigger-intent-restore"),
            &[],
        )
        .await;
    let request = crate::provider::LaunchProviderRequest::new(
        &session_id,
        "dev-stub",
        "slow-structured",
        "default",
        "model",
    )
    .with_agent_id(&agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        &run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "slow-ack".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime.owned.provider_run_projection.update(run);
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let state = runtime.clone();
    let due = trigger.next_run_at_ms();
    let firing = tokio::spawn(async move { state.fire_due_agent_triggers(due).await });
    wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !runtime
            .owned
            .provider_store
            .structured_prompt_io_in_flight(&run_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Submit command must reach the mailbox");

    // The kernel dies here: the provider holds the message, nothing
    // acknowledged it, and the queue entry is still on disk.
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let crashed = serde_json::to_value(
        crate::durable_prompt_state::DurablePromptStateEventPayload::capture(
            &session,
            &agent_id,
            &runtime.owned.prompt_state_owner,
        ),
    )
    .unwrap();
    let mut restored: crate::durable_prompt_state::DurablePromptStateEventPayload =
        serde_json::from_value(crashed).unwrap();
    restored.restore_private_states();
    assert!(
        restored
            .queued_prompts
            .front()
            .is_some_and(|prompt| prompt.local_steer_submitted()),
        "the durable queue must remember the steer was handed to the provider"
    );

    let events = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    firing.abort();
    let _ = firing.await;
    let (runtime, _) = restart_from_log_cut(&events, events.len(), "trigger-intent-restored").await;
    let dropped = runtime.owned.reconcile_inactive_local_steers();
    assert_eq!(dropped.len(), 1, "the held firing must leave the queue");
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(queued.is_empty(), "a held steer must never be replayed");
    assert!(
        session.agent_triggers().is_empty(),
        "the once-trigger counts as sent and cannot fire the message again"
    );
    assert!(session
        .durable_runtime_snapshot()
        .queued_prompts_for_agent(&agent_id)
        .is_none_or(|prompts| prompts.is_empty()));
}

#[derive(Clone, Copy, PartialEq)]
enum StopWhile {
    AnotherWriteHoldsTheProvider,
    TheMessageIsPrepared,
    TheProviderTakesIt,
    ClaudeWaits(&'static str),
    ClaudeHasTheText,
}

const PERMISSION_OPEN: &str = "permission:open-question";
const TRUST_QUESTION_OPEN: &str = "startup-workspace-trust:open-question";

struct WaitingMessage {
    _worktree: crate::test_support::TestWorktree,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    attachment_id: String,
    run_id: String,
    prompt_id: String,
}

/// A running turn on `provider`, and a person's message waiting behind it.
async fn with_a_waiting_message(tag: &str, provider: &str) -> WaitingMessage {
    let (worktree, runtime, session_id, agent_id, attachment_id, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            durable_state_config(tag),
            &[],
        )
        .await;
    install_structured_run(
        &runtime,
        &session_id,
        &agent_id,
        &run_id,
        provider,
        "slow-ack",
    );
    runtime
        .submit_prepared_prompt_with_queue_policy(
            crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: crate::session::PromptQueueItem::new(
                    runtime.owned.session_store.reserve_prompt_id(),
                    &attachment_id,
                    &agent_id,
                    "a person's waiting message",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: true,
                refresh_projection: false,
            },
            true,
        )
        .await
        .unwrap();
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    let prompt_id = queued[0].id().to_string();
    WaitingMessage {
        _worktree: worktree,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        run_id,
        prompt_id,
    }
}

/// "Send now" on a person's message, then Chariox stops: while the message still waits
/// for the provider, while it is prepared for it, or inside the write itself.
async fn stop_while_a_person_sends_now(
    at: StopWhile,
) -> (KernelRuntimeState, String, String, String) {
    let WaitingMessage {
        _worktree,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        run_id,
        prompt_id,
    } = with_a_waiting_message("send-now-stop", "slow-structured").await;
    let claude = match at {
        StopWhile::ClaudeWaits(question) => {
            Some(install_claude_run(&runtime, &session_id, &agent_id, &run_id, question).await)
        }
        StopWhile::ClaudeHasTheText => {
            Some(install_claude_run(&runtime, &session_id, &agent_id, &run_id, "").await)
        }
        _ => None,
    };
    let lane = runtime.provider_runtime_lanes.acquire(&run_id).await;
    // The last step of the preparation waits for this Room's barrier.
    let barrier = runtime
        .owned
        .room_secret_observations
        .barrier(&session_id)
        .unwrap();
    let preparation = barrier.clone().write_owned().await;
    let waiters = Arc::strong_count(&barrier);
    let sending = tokio::spawn({
        let (runtime, session, agent) = (runtime.clone(), session_id.clone(), agent_id.clone());
        let prompt = prompt_id.clone();
        async move {
            runtime
                .steer_queued_prompt_with_external_authority(
                    &session,
                    &agent,
                    &attachment_id,
                    &prompt,
                    None,
                )
                .await
        }
    });
    if at == StopWhile::TheMessageIsPrepared {
        drop(lane);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while Arc::strong_count(&barrier) == waiters {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the message must be in its preparation");
        assert!(!runtime
            .owned
            .provider_store
            .structured_prompt_io_in_flight(&run_id));
    } else if at == StopWhile::TheProviderTakesIt {
        drop(preparation);
        drop(lane);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !runtime
                .owned
                .provider_store
                .structured_prompt_io_in_flight(&run_id)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the message must be in the provider write");
    } else if let Some(claude) = &claude {
        drop(preparation);
        drop(lane);
        claude.wait_for_attempt(&runtime).await;
    } else {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!sending.is_finished(), "nothing is confirmed yet");
    let events = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    sending.abort();
    let _ = sending.await;
    if claude.is_some() {
        end_claude_run(&runtime, &run_id).await;
    }
    let (restarted, _) = restart_from_log_cut(&events, events.len(), "send-now-restored").await;
    restarted.owned.reconcile_inactive_local_steers();
    (restarted, session_id, agent_id, prompt_id)
}

fn queued_and_shown(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> (Vec<String>, Vec<String>) {
    let session = runtime.owned.session_snapshot(session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, agent_id);
    let shown = runtime
        .owned
        .operational_history_store
        .load_session_events(session_id, Some(agent_id))
        .unwrap()
        .into_iter()
        .filter_map(|event| event.content)
        .collect();
    (
        queued
            .iter()
            .map(|prompt| prompt.id().to_string())
            .collect(),
        shown,
    )
}

#[tokio::test]
async fn a_stop_before_the_provider_write_leaves_the_persons_message_queued() {
    for at in [
        StopWhile::AnotherWriteHoldsTheProvider,
        StopWhile::TheMessageIsPrepared,
        StopWhile::ClaudeWaits(PERMISSION_OPEN),
        StopWhile::ClaudeWaits(TRUST_QUESTION_OPEN),
    ] {
        let (runtime, session_id, agent_id, prompt_id) = stop_while_a_person_sends_now(at).await;
        let (queued, shown) = queued_and_shown(&runtime, &session_id, &agent_id);
        assert_eq!(queued, vec![prompt_id]);
        assert!(
            !shown.iter().any(|text| text.contains("waiting message")),
            "an unsent message must not read as sent: {shown:?}"
        );
    }
}

#[tokio::test]
async fn a_stop_inside_the_provider_write_shows_the_persons_message_and_sends_no_second() {
    for at in [StopWhile::TheProviderTakesIt, StopWhile::ClaudeHasTheText] {
        let (runtime, session_id, agent_id, _) = stop_while_a_person_sends_now(at).await;
        let (queued, shown) = queued_and_shown(&runtime, &session_id, &agent_id);
        assert!(queued.is_empty(), "the agent may already have it");
        assert!(
            shown.iter().any(|text| text.contains("waiting message")),
            "the person must still find the text: {shown:?}"
        );
        assert!(
            shown
                .iter()
                .any(|text| text.contains("may not have reached the agent")),
            "the person must be told: {shown:?}"
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    PersonStopsTheTurn,
    TurnEnds,
    TerminalIsGone,
}

/// "Send now" on a Claude that shows `question` (or none), with something in between.
/// Returns whether it counts as sent, where the message is, the notes, and Claude's marker.
async fn send_now_to_claude(
    question: &str,
    meanwhile: Meanwhile,
) -> (bool, Vec<String>, Vec<String>, String) {
    let waiting = with_a_waiting_message("send-now-claude", "slow-structured").await;
    let runtime = &waiting.runtime;
    let (session_id, agent_id) = (&waiting.session_id, &waiting.agent_id);
    let claude = install_claude_run(runtime, session_id, agent_id, &waiting.run_id, question).await;
    let session = runtime.owned.session_snapshot(session_id).unwrap();
    let sending = runtime.steer_queued_prompt_with_external_authority(
        session_id,
        agent_id,
        &waiting.attachment_id,
        &waiting.prompt_id,
        None,
    );
    let between = async {
        claude.wait_for_attempt(runtime).await;
        let turns = &runtime.owned.prompt_state_owner;
        match meanwhile {
            Meanwhile::PersonStopsTheTurn => {
                turns
                    .begin_cancelling_prompt_if_matches(&session, agent_id, None)
                    .expect("the running turn is stopped");
            }
            Meanwhile::TurnEnds => {
                turns
                    .complete_active_prompt_only(&session, agent_id)
                    .expect("the running turn ends");
            }
            Meanwhile::TerminalIsGone => {
                let mut app = runtime.app.lock().await;
                app.pty_mut()
                    .remove_process_retrying(&waiting.run_id)
                    .unwrap();
            }
        }
    };
    let (sent, ()) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(sending, between)
    })
    .await
    .expect("the person gets an answer");
    let (mut waits, shown) = queued_and_shown(runtime, session_id, agent_id);
    // After the turn's end the kept message goes out as the next turn.
    let (active, _) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, agent_id);
    waits.extend(
        active
            .map(|prompt| prompt.id().to_string())
            .filter(|id| *id == waiting.prompt_id),
    );
    let kept = waits.iter().filter(|id| **id == waiting.prompt_id).count();
    assert_eq!(
        kept,
        usize::from(sent.is_err()),
        "{waits:?}, {:?}",
        sent.err()
    );
    let marker = claude.marker();
    end_claude_run(runtime, &waiting.run_id).await;
    (sent.is_ok(), waits, shown, marker)
}

#[tokio::test]
async fn a_turn_that_is_over_while_claude_waits_leaves_the_persons_message_waiting() {
    for question in [PERMISSION_OPEN, TRUST_QUESTION_OPEN] {
        for meanwhile in [Meanwhile::PersonStopsTheTurn, Meanwhile::TurnEnds] {
            let (sent, _, shown, marker) = send_now_to_claude(question, meanwhile).await;
            assert!(!sent, "{question} {meanwhile:?}: Claude never got it");
            assert_eq!(marker, question, "nothing was typed");
            assert!(
                !shown
                    .iter()
                    .any(|text| text.contains("confirmed this message")
                        || text.contains("confirm this message")),
                "{question} {meanwhile:?}: no note about a message that waits: {shown:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_message_typed_into_claude_is_not_sent_again_when_the_rest_fails() {
    for (meanwhile, note) in [
        (
            Meanwhile::PersonStopsTheTurn,
            steer_delivery_notes::TURN_ENDED_FIRST,
        ),
        (
            Meanwhile::TerminalIsGone,
            steer_delivery_notes::NOT_CONFIRMED_IN_TIME,
        ),
    ] {
        let (sent, _, shown, _) = send_now_to_claude("", meanwhile).await;
        assert!(sent, "{meanwhile:?}: Claude may have it");
        let count = |text: &str| shown.iter().filter(|shown| shown.contains(text)).count();
        assert_eq!(count("a person's waiting message"), 1, "{shown:?}");
        assert_eq!(count(note), 1, "{meanwhile:?}: {shown:?}");
    }
}

#[tokio::test]
async fn the_mark_is_stored_before_the_first_text_goes_to_claude() {
    let waiting = with_a_waiting_message("send-now-mark", "slow-structured").await;
    let runtime = &waiting.runtime;
    let claude = install_claude_run(
        runtime,
        &waiting.session_id,
        &waiting.agent_id,
        &waiting.run_id,
        "",
    )
    .await;
    // Two steps of the sending wait for the Room's barrier: fetching Claude's output, then
    // the attempt that types the text. The second lock queues up between them.
    let barrier = runtime
        .owned
        .room_secret_observations
        .barrier(&waiting.session_id)
        .unwrap();
    let before_the_output = barrier.clone().write_owned().await;
    let waiters = Arc::strong_count(&barrier);
    let one_more_waits = || async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while Arc::strong_count(&barrier) == waiters {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the sending must reach the barrier");
    };
    let sending = runtime.steer_queued_prompt_with_external_authority(
        &waiting.session_id,
        &waiting.agent_id,
        &waiting.attachment_id,
        &waiting.prompt_id,
        None,
    );
    let terminal_goes_before_the_first_text = async {
        one_more_waits().await;
        let before_the_attempt = barrier.clone().write_owned();
        tokio::pin!(before_the_attempt);
        assert!(
            futures_util::poll!(before_the_attempt.as_mut()).is_pending(),
            "it queues up behind the output"
        );
        drop(before_the_output);
        let before_the_attempt = before_the_attempt.await;
        one_more_waits().await;
        // The very first write finds no terminal: nothing goes out.
        runtime
            .app
            .lock()
            .await
            .pty_mut()
            .remove_process_retrying(&waiting.run_id)
            .unwrap();
        drop(before_the_attempt);
    };
    let (sent, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(sending, terminal_goes_before_the_first_text)
    })
    .await
    .expect("the person gets an answer");
    let refusal = sent.err().expect("nothing was written");
    assert!(
        matches!(&refusal, DaemonError::PtyProcessNotFound { .. }),
        "the write itself fails: {refusal:?}"
    );
    assert_eq!(claude.marker(), "", "no text went out");
    let (queued, _) = queued_and_shown(runtime, &waiting.session_id, &waiting.agent_id);
    assert_eq!(queued, vec![waiting.prompt_id.clone()], "it still waits");
    let events = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    end_claude_run(runtime, &waiting.run_id).await;
    // A stop of Chariox at the moment of that write.
    let cut = 1 + events
        .iter()
        .position(|event| {
            event
                .payload
                .to_string()
                .contains("\"local_steer_submitted\":true")
        })
        .expect("the mark is stored before the write");
    let (restarted, _) = restart_from_log_cut(&events, cut, "send-now-mark-restored").await;
    restarted.owned.reconcile_inactive_local_steers();
    let (queued, shown) = queued_and_shown(&restarted, &waiting.session_id, &waiting.agent_id);
    assert!(queued.is_empty(), "Claude may have it: no second one");
    let copies = shown
        .iter()
        .filter(|text| text.contains("a person's waiting message"))
        .count();
    assert_eq!(copies, 1, "the person still finds the text: {shown:?}");
    assert!(
        shown
            .iter()
            .any(|text| text == steer_delivery_notes::CHARIOX_STOPPED),
        "the person must be told: {shown:?}"
    );
}

#[tokio::test]
async fn a_message_nobody_confirmed_is_followed_by_a_note_in_the_same_turn() {
    for (stopped, note) in [
        (false, steer_delivery_notes::NOT_CONFIRMED_IN_TIME),
        (true, steer_delivery_notes::TURN_ENDED_FIRST),
    ] {
        let waiting = with_a_waiting_message("send-now-unclear", "lost-ack-structured").await;
        let runtime = &waiting.runtime;
        let session = runtime.owned.session_snapshot(&waiting.session_id).unwrap();
        let (active, _) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &waiting.agent_id);
        let turn_prompt_id = active.unwrap().id().to_string();
        let probe = runtime
            .owned
            .provider_store
            .write()
            .submit_probe_for_run(&waiting.run_id)
            .hold_reply();
        let sending = runtime.steer_queued_prompt_with_external_authority(
            &waiting.session_id,
            &waiting.agent_id,
            &waiting.attachment_id,
            &waiting.prompt_id,
            None,
        );
        let answer = async {
            probe
                .wait_for_submit_count(1, std::time::Duration::from_secs(5))
                .await;
            if stopped {
                runtime
                    .owned
                    .prompt_state_owner
                    .begin_cancelling_prompt_if_matches(
                        &session,
                        &waiting.agent_id,
                        Some(&turn_prompt_id),
                    )
                    .expect("the running turn is stopped");
            }
            probe.release_reply();
        };
        let (sent, ()) = tokio::join!(sending, answer);
        sent.expect("a message that may have arrived is not refused");
        let (queued, _) = queued_and_shown(runtime, &waiting.session_id, &waiting.agent_id);
        assert!(queued.is_empty(), "it is not sent a second time");
        let events = runtime
            .owned
            .operational_history_store
            .load_session_events(&waiting.session_id, Some(&waiting.agent_id))
            .unwrap();
        let at = |text: &str| {
            let found: Vec<_> = events
                .iter()
                .enumerate()
                .filter(|(_, event)| {
                    event
                        .content
                        .as_deref()
                        .is_some_and(|content| content.contains(text))
                })
                .collect();
            assert_eq!(found.len(), 1, "exactly once: {text}");
            (found[0].0, found[0].1.prompt_id.clone())
        };
        let (message, note) = (at("a person's waiting message"), at(note));
        assert!(message.0 < note.0, "the note stands after the message");
        assert_eq!(note.1.as_deref(), Some(turn_prompt_id.as_str()));
        assert_eq!(message.1, note.1, "both stand in the turn it was sent into");
    }
}

struct ClaudeRun {
    directory: tempfile::TempDir,
}

impl ClaudeRun {
    fn marker(&self) -> String {
        std::fs::read_to_string(self.directory.path().join("active-prompt-id")).unwrap()
    }

    /// Until the first attempt is over: it typed the text, or it only waited.
    async fn wait_for_attempt(&self, runtime: &KernelRuntimeState) {
        let before = self.marker();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !runtime
                .owned
                .terminal_stream
                .input_records()
                .iter()
                .any(|record| String::from_utf8_lossy(&record.bytes).contains("waiting message"))
            {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("Claude must get an attempt");
        // The attempt holds the app from its start to its end.
        drop(runtime.app.lock().await);
        let after = self.marker();
        assert!(
            after == before && !before.is_empty()
                || before.is_empty() && after.starts_with("submit-wait:"),
            "{before:?} -> {after:?}"
        );
    }
}

/// A Claude terminal that takes any text; `question` is what it still waits for, or "".
async fn install_claude_run(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    run_id: &str,
    question: &str,
) -> ClaudeRun {
    let directory = tempfile::tempdir().unwrap();
    let context_file = directory.path().join("hidden-context.txt");
    std::fs::write(&context_file, "").unwrap();
    std::fs::write(directory.path().join("active-prompt-id"), question).unwrap();
    let request = crate::provider::LaunchProviderRequest::new(
        session_id, "claude", "claude", "default", "sonnet",
    )
    .with_agent_id(agent_id)
    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let mut run = crate::provider::RuntimeProviderRun::new(
        run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "send-now-claude".into(),
            pty_target: Some("send-now-claude".into()),
            pty_program: Some("/bin/cat".into()),
            pty_args: vec![],
            pty_env: std::collections::BTreeMap::from([(
                "CHARIOX_CLAUDE_NATIVE_CONTEXT".into(),
                context_file.display().to_string(),
            )]),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    let mut app = runtime.app.lock().await;
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run.clone());
    app.pty_mut().spawn_for_run(&run).unwrap();
    crate::app::ProviderProcessTracker::new(&mut app)
        .register_managed_run(&run)
        .unwrap();
    ClaudeRun { directory }
}

async fn end_claude_run(runtime: &KernelRuntimeState, run_id: &str) {
    let mut app = runtime.app.lock().await;
    // A test may have taken the terminal away already.
    let _ = app.pty_mut().remove_process_retrying(run_id);
    crate::app::ProviderProcessTracker::new(&mut app)
        .remove_run(run_id)
        .unwrap();
}

fn install_slow_structured_run(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    run_id: &str,
    process_label: &str,
) {
    install_structured_run(
        runtime,
        session_id,
        agent_id,
        run_id,
        "slow-structured",
        process_label,
    );
}

fn install_structured_run(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    run_id: &str,
    provider: &str,
    process_label: &str,
) {
    let request = crate::provider::LaunchProviderRequest::new(
        session_id, "dev-stub", provider, "default", "model",
    )
    .with_agent_id(agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: process_label.into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime.owned.provider_run_projection.update(run);
}

pub(in crate::runtime::state) fn durable_state_config(tag: &str) -> crate::config::DaemonConfig {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(
        config
            .test_state_dir()
            .join(format!("{tag}.db"))
            .display()
            .to_string(),
    );
    config
}

/// Starts a kernel from a durable log that stops right before `events[cut]`,
/// which is what a stop between two durable writes leaves on disk.
async fn restart_from_log_cut(
    events: &[crate::durable_state::DurableStateEvent],
    cut: usize,
    tag: &str,
) -> (KernelRuntimeState, crate::config::DaemonConfig) {
    let config = durable_state_config(tag);
    let path = std::path::PathBuf::from(config.user_config.state.path.clone().unwrap());
    {
        let store = crate::durable_state::DurableKernelStateStore::open(path).unwrap();
        // The Skills home pin names the journal it was written to; this copy lives at a
        // new path, so the restarted kernel pins its own journal instead.
        for event in events[..cut]
            .iter()
            .filter(|event| event.kind != "skills.v2.home")
        {
            store
                .append_event(&event.kind, event.subject_id.clone(), event.payload.clone())
                .unwrap();
        }
    }
    let app = crate::app::DaemonApp::bootstrap(config.clone()).expect("restart boots");
    let runtime = super::super::local_prompt_dispatch_runtime::tests::owned_runtime_state(
        &std::sync::Arc::new(tokio::sync::Mutex::new(app)),
    )
    .await;
    (runtime, config)
}

fn reject_trigger_settlement(runtime: &KernelRuntimeState) -> rusqlite::Connection {
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_trigger_settlement BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'session.updated'
               AND json_extract(NEW.payload_json, '$.reason') = 'agent_trigger_fired'
             BEGIN SELECT RAISE(FAIL, 'injected trigger settlement failure'); END;",
        )
        .unwrap();
    connection
}

async fn settlement_failure_retains_held_firing(restart_recovery: bool) {
    let config = durable_state_config("trigger-settlement-failure");
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config,
            &[],
        )
        .await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let state = runtime.clone();
    let due = trigger.next_run_at_ms();
    let connection = (!restart_recovery).then(|| reject_trigger_settlement(&runtime));
    let firing = tokio::spawn(async move { state.fire_due_agent_triggers(due).await });
    wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !runtime
            .owned
            .provider_store
            .structured_prompt_io_in_flight(&run_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let runtime = if restart_recovery {
        let events = runtime
            .owned
            .durable_state_store
            .load_events_after(0)
            .unwrap();
        firing.abort();
        let (restarted, _) =
            restart_from_log_cut(&events, events.len(), "settlement-failure-restart").await;
        let _connection = reject_trigger_settlement(&restarted);
        assert!(
            restarted.owned.reconcile_inactive_local_steers().is_empty(),
            "failed settlement must not remove the held firing"
        );
        restarted
    } else {
        tokio::time::timeout(std::time::Duration::from_secs(5), firing)
            .await
            .unwrap()
            .unwrap();
        drop(connection);
        runtime
    };
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(
        queued.iter().any(|prompt| prompt.local_steer_submitted()),
        "failed settlement must retain the hold in memory"
    );
    let events = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    let (restarted, _) =
        restart_from_log_cut(&events, events.len(), "settlement-failure-restored").await;
    let session = restarted.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = restarted
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(
        queued.iter().any(|prompt| prompt.local_steer_submitted()),
        "failed settlement must retain the durable hold across restart"
    );
    assert_restart_cannot_refire(
        &restarted,
        &agent_id,
        "settlement append failed then recovered",
    );
}

#[tokio::test]
async fn trigger_steer_settlement_recovers_on_live_maintenance_without_replay() {
    let config = durable_state_config("trigger-live-settlement-retry");
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config,
            &[],
        )
        .await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let connection = reject_trigger_settlement(&runtime);
    let due = trigger.next_run_at_ms();
    runtime.fire_due_agent_triggers(due).await;
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    let held = queued
        .iter()
        .find(|prompt| prompt.local_steer_submitted())
        .expect("failed settlement must retain the delivery hold")
        .id()
        .to_string();
    let completed = runtime
        .owned
        .provider_store
        .drain_finished_structured_prompt_submit_jobs();
    assert_eq!(
        completed
            .iter()
            .filter(|job| job.provider_run_id == run_id && job.prompt_id == held)
            .count(),
        1
    );
    connection
        .execute_batch("DROP TRIGGER reject_trigger_settlement;")
        .unwrap();
    for tick in 0..3 {
        runtime.fire_due_agent_triggers(due + tick * 1_000).await;
    }
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(
        !queued.iter().any(|prompt| prompt.id() == held),
        "ordinary live maintenance must clear a settled hold without restarting"
    );
    let delivery = session
        .trigger_deliveries()
        .iter()
        .find(|delivery| delivery.prompt_id() == held)
        .expect("uncertain settlement must expose the person's resend action");
    assert_eq!(
        delivery.state(),
        crate::session::TriggerDeliveryState::NotConfirmed
    );
    assert_eq!(delivery.busy_policy(), AgentTriggerBusyPolicy::Steer);
    assert!(session
        .agent_triggers()
        .iter()
        .all(|known| known.id() != trigger.id()));
    let completed = runtime
        .owned
        .provider_store
        .drain_finished_structured_prompt_submit_jobs();
    assert_eq!(
        completed
            .iter()
            .filter(|job| job.provider_run_id == run_id && job.prompt_id == held)
            .count(),
        0,
        "recovery must never send the provider another message"
    );
}

#[derive(Clone, Copy)]
enum HoldRecoveryPath {
    Live,
    Restart,
    // The hold is removed, then the kernel stops before the next prompt
    // is promoted: the identities that would have woken it are lost.
    LiveThenRestart,
    RestartThenRestart,
}

#[tokio::test]
async fn hold_recovery_dispatches_remaining_user_prompt_once_cases() {
    // MP-08/MP-10/MP-11: clearing a hold must wake ordinary queued work.
    {
        eprintln!("case: live_hold_recovery_dispatches_remaining_user_prompt_once");
        hold_recovery_dispatches_remaining_user_prompt_once(HoldRecoveryPath::Live).await;
    }
    {
        eprintln!("case: restart_hold_recovery_dispatches_remaining_user_prompt_once");
        hold_recovery_dispatches_remaining_user_prompt_once(HoldRecoveryPath::Restart).await;
    }
    {
        eprintln!("case: restart_after_live_hold_removal_dispatches_remaining_user_prompt_once");
        hold_recovery_dispatches_remaining_user_prompt_once(HoldRecoveryPath::LiveThenRestart)
            .await;
    }
    {
        eprintln!("case: second_restart_after_hold_removal_dispatches_remaining_user_prompt_once");
        hold_recovery_dispatches_remaining_user_prompt_once(HoldRecoveryPath::RestartThenRestart)
            .await;
    }
}

async fn hold_recovery_dispatches_remaining_user_prompt_once(path: HoldRecoveryPath) {
    let mut config = durable_state_config("trigger-live-queue-recovery");
    config.room_agent_tools = false;
    let (_worktree, runtime, session_id, agent_id, attachment_id, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config,
            &[],
        )
        .await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let connection = reject_trigger_settlement(&runtime);
    runtime
        .fire_due_agent_triggers(trigger.next_run_at_ms())
        .await;
    runtime
        .owned
        .provider_store
        .drain_finished_structured_prompt_submit_jobs();
    let prompt = crate::session::PromptQueueItem::new(
        "user-behind-hold",
        &attachment_id,
        &agent_id,
        "Run the accepted user work",
        crate::session::PromptStatus::Queued,
    );
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Queued { prompt } = submission.outcome else {
        panic!("user work must queue behind the held steer");
    };
    let admitted_prompt_id = prompt.id().to_string();
    runtime
        .complete_agent_prompt_with_external_authority(&session_id, &agent_id, None, None)
        .await
        .unwrap();
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(active.is_none());
    assert_eq!(
        queued.len(),
        2,
        "completion cannot cross the held queue head"
    );
    let (runtime, _recovery) = match path {
        HoldRecoveryPath::Live => {
            connection
                .execute_batch("DROP TRIGGER reject_trigger_settlement;")
                .unwrap();
            runtime
                .fire_due_agent_triggers(trigger.next_run_at_ms())
                .await;
            (runtime, None)
        }
        HoldRecoveryPath::Restart => {
            let events = runtime
                .owned
                .durable_state_store
                .load_events_after(0)
                .unwrap();
            let (restarted, _) =
                restart_from_log_cut(&events, events.len(), "held-user-queue-restart").await;
            install_slow_structured_run(&restarted, &session_id, &agent_id, &run_id, "slow-ack");
            let recovery = restarted.spawn_durable_restart_recovery();
            (restarted, Some(recovery))
        }
        HoldRecoveryPath::LiveThenRestart | HoldRecoveryPath::RestartThenRestart => {
            let mut stopped = runtime;
            if matches!(path, HoldRecoveryPath::RestartThenRestart) {
                let events = stopped
                    .owned
                    .durable_state_store
                    .load_events_after(0)
                    .unwrap();
                let (first, _) =
                    restart_from_log_cut(&events, events.len(), "held-user-queue-first").await;
                stopped = first;
            }
            connection
                .execute_batch("DROP TRIGGER reject_trigger_settlement;")
                .unwrap();
            // Hold removal is durable; the promotion behind it never ran.
            assert_eq!(stopped.owned.reconcile_inactive_local_steers().len(), 1);
            let session = stopped.owned.session_snapshot(&session_id).unwrap();
            let (active, queued) = stopped
                .owned
                .prompt_state_owner
                .state_parts(&session, &agent_id);
            assert!(active.is_none());
            assert_eq!(queued.len(), 1);
            let events = stopped
                .owned
                .durable_state_store
                .load_events_after(0)
                .unwrap();
            let (restarted, _) =
                restart_from_log_cut(&events, events.len(), "held-user-queue-second").await;
            install_slow_structured_run(&restarted, &session_id, &agent_id, &run_id, "slow-ack");
            let recovery = restarted.spawn_durable_restart_recovery();
            (restarted, Some(recovery))
        }
    };
    let jobs = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let jobs = runtime
                .owned
                .provider_store
                .drain_finished_structured_prompt_submit_jobs();
            if !jobs.is_empty() {
                break jobs;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("maintenance must deliver the user prompt to the provider");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].prompt_id, admitted_prompt_id);
    assert_eq!(jobs[0].provider_run_id, run_id);
    assert!(jobs[0].result.is_ok());
    runtime
        .fire_due_agent_triggers(trigger.next_run_at_ms())
        .await;
    assert!(runtime
        .owned
        .provider_store
        .drain_finished_structured_prompt_submit_jobs()
        .is_empty());
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert_eq!(active.unwrap().id(), admitted_prompt_id);
    assert!(queued.is_empty());
}

// MP-08/MP-10/MP-11: a hold that cannot leave the durable queue stays a hold.
#[tokio::test]
async fn failed_hold_removal_keeps_the_hold_and_a_later_tick_wakes_the_queue() {
    let mut config = durable_state_config("trigger-hold-removal-failure");
    config.room_agent_tools = false;
    let (_worktree, runtime, session_id, agent_id, attachment_id, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config,
            &[],
        )
        .await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let settlement = reject_trigger_settlement(&runtime);
    runtime
        .fire_due_agent_triggers(trigger.next_run_at_ms())
        .await;
    runtime
        .owned
        .provider_store
        .drain_finished_structured_prompt_submit_jobs();
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "user-behind-hold",
                &attachment_id,
                &agent_id,
                "Run the accepted user work",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Queued { prompt } = submission.outcome else {
        panic!("user work must queue behind the held steer");
    };
    let user_prompt_id = prompt.id().to_string();
    runtime
        .complete_agent_prompt_with_external_authority(&session_id, &agent_id, None, None)
        .await
        .unwrap();
    // The settlement can be written now, but the queue removal cannot.
    settlement
        .execute_batch("DROP TRIGGER reject_trigger_settlement;")
        .unwrap();
    settlement
        .execute_batch(&format!(
            "CREATE TRIGGER reject_hold_removal BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = '{}'
                 BEGIN SELECT RAISE(FAIL, 'injected hold removal failure'); END;",
            crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND
        ))
        .unwrap();

    runtime
        .fire_due_agent_triggers(trigger.next_run_at_ms())
        .await;

    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(
        queued.iter().any(|prompt| prompt.local_steer_submitted()),
        "a removal that was not persisted must keep the hold in memory"
    );
    assert_eq!(queued.len(), 2, "the user prompt still waits behind it");
    settlement
        .execute_batch("DROP TRIGGER reject_hold_removal;")
        .unwrap();

    runtime
        .fire_due_agent_triggers(trigger.next_run_at_ms())
        .await;

    let jobs = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let jobs = runtime
                .owned
                .provider_store
                .drain_finished_structured_prompt_submit_jobs();
            if !jobs.is_empty() {
                break jobs;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the next maintenance tick must deliver the user prompt");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].prompt_id, user_prompt_id);
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert_eq!(active.unwrap().id(), user_prompt_id);
    assert!(queued.is_empty());
}

#[tokio::test]
async fn settlement_failure_retains_held_firing_cases() {
    // MP-08/MP-10/MP-11: failed appends must preserve the replay barrier.
    {
        eprintln!("case: live_settlement_failure_retains_held_firing");
        settlement_failure_retains_held_firing(false).await;
    }
    {
        eprintln!("case: restart_settlement_failure_retains_held_firing");
        settlement_failure_retains_held_firing(true).await;
    }
}

fn assert_restart_cannot_refire(runtime: &KernelRuntimeState, agent_id: &str, at: &str) {
    runtime.owned.reconcile_inactive_local_steers();
    assert!(
        runtime
            .owned
            .session_store
            .write()
            .claim_due_agent_triggers(u64::MAX)
            .is_empty(),
        "{at}: an overdue trigger would fire the steered message again"
    );
    for session in runtime.owned.session_store.list_all_sessions() {
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, agent_id);
        assert!(queued.is_empty(), "{at}: a held steer must not stay queued");
    }
}

fn final_trigger_steer_writes(events: &[crate::durable_state::DurableStateEvent]) -> [usize; 2] {
    let removal = events
        .iter()
        .rposition(|event| {
            event.kind == crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND
        })
        .expect("the queue removal must be durable");
    let settlement = events
        .iter()
        .rposition(|event| {
            event.kind == "session.updated" && event.payload["reason"] == "agent_trigger_fired"
        })
        .expect("the trigger settlement must be durable");
    let mut cuts = [removal, settlement];
    cuts.sort_unstable();
    cuts
}

// MP-08/MP-09/MP-10: a stop between the two durable writes of a steered
// firing (queue removal, trigger settlement) must not fire it again.
#[tokio::test]
async fn trigger_steer_stop_between_removal_and_settlement_does_not_refire() {
    let config = durable_state_config("trigger-steer-cut");
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config,
            &[],
        )
        .await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let state = runtime.clone();
    let due = trigger.next_run_at_ms();
    let firing = tokio::spawn(async move { state.fire_due_agent_triggers(due).await });
    wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !runtime
            .owned
            .provider_store
            .structured_prompt_io_in_flight(&run_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Submit command must reach the mailbox");
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &agent_id)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), firing)
        .await
        .unwrap()
        .unwrap();
    let events = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    for cut in final_trigger_steer_writes(&events) {
        let (restarted, _) = restart_from_log_cut(&events, cut, "trigger-steer-restart").await;
        assert_restart_cannot_refire(&restarted, &agent_id, &format!("log cut at {cut}"));
        let recovered = restarted.owned.session_snapshot(&session_id).unwrap();
        let delivery = recovered
            .trigger_deliveries()
            .iter()
            .find(|delivery| delivery.trigger_id() == trigger.id())
            .expect("the firing must remain recorded after recovery");
        assert_eq!(
            delivery.busy_policy(),
            AgentTriggerBusyPolicy::Steer,
            "restart must preserve steering after the once trigger retired"
        );
    }
}

#[tokio::test]
async fn recurring_resend_recovery_preserves_schedule_cases() {
    {
        eprintln!("case: recurring_resend_recovery_preserves_schedule_after_restart");
        recurring_resend_recovery_preserves_schedule(true).await;
    }
    {
        eprintln!("case: recurring_resend_recovery_preserves_schedule_after_append_failure");
        recurring_resend_recovery_preserves_schedule(false).await;
    }
}

// MP-08/MP-10/MP-11: a resend is another delivery, not another scheduled occurrence.
async fn recurring_resend_recovery_preserves_schedule(restart: bool) {
    let config = durable_state_config("recurring-resend-recovery");
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config,
            &[],
        )
        .await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "ack-lost");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Every).await;
    runtime
        .fire_due_agent_triggers(trigger.next_run_at_ms())
        .await;
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let original = session.trigger_deliveries()[0].clone();
    let expected = session
        .agent_triggers()
        .iter()
        .find(|t| t.id() == trigger.id())
        .unwrap()
        .clone();
    assert_eq!(expected.fired(), 1);
    let connection = reject_trigger_settlement(&runtime);
    let owner = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert!(
        runtime
            .resend_trigger_delivery(
                crate::local::ResendTriggerDeliveryRequest {
                    session_id: session_id.clone(),
                    prompt_id: original.prompt_id().into(),
                    visitor: None,
                },
                owner.owner_user_id()
            )
            .await
            .is_err(),
        "the resend settlement must fail"
    );
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    let held = queued
        .iter()
        .find(|prompt| prompt.local_steer_submitted())
        .unwrap();
    let replacement_id = held.id().to_string();
    assert_eq!(held.trigger_resend_of(), Some(original.prompt_id()));
    let recovered = if restart {
        let events = runtime
            .owned
            .durable_state_store
            .load_events_after(0)
            .unwrap();
        restart_from_log_cut(&events, events.len(), "recurring-resend-restarted")
            .await
            .0
    } else {
        connection
            .execute_batch("DROP TRIGGER reject_trigger_settlement;")
            .unwrap();
        runtime.clone()
    };
    recovered
        .fire_due_agent_triggers(trigger.next_run_at_ms())
        .await;
    let session = recovered.owned.session_snapshot(&session_id).unwrap();
    let actual = session
        .agent_triggers()
        .iter()
        .find(|t| t.id() == trigger.id())
        .unwrap();
    assert_eq!(
        actual.fired(),
        expected.fired(),
        "resend recovery must not count a new occurrence"
    );
    assert_eq!(
        actual.next_run_at_ms(),
        expected.next_run_at_ms(),
        "resend recovery must preserve the original schedule"
    );
    assert_eq!(
        session
            .trigger_deliveries()
            .iter()
            .find(|d| d.prompt_id() == original.prompt_id())
            .unwrap()
            .state(),
        crate::session::TriggerDeliveryState::Resent
    );
    let replacement = session
        .trigger_deliveries()
        .iter()
        .find(|d| d.prompt_id() == replacement_id)
        .unwrap();
    assert_eq!(
        replacement.state(),
        crate::session::TriggerDeliveryState::NotConfirmed
    );
    let (_, queued) = recovered
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(!queued.iter().any(|p| p.id() == replacement_id));
    assert!(recovered
        .owned
        .durable_state_store
        .trigger_firing_settled(&session_id, &replacement_id)
        .unwrap());
}

#[tokio::test]
async fn recurring_steer_settlement_is_idempotent_cases() {
    {
        eprintln!("case: recurring_steer_settlement_is_idempotent_after_restart");
        recurring_steer_settlement_is_idempotent(false).await;
    }
    {
        eprintln!("case: confirmed_recurring_steer_settlement_is_idempotent_after_restart");
        recurring_steer_settlement_is_idempotent(true).await;
    }
}

async fn recurring_steer_settlement_is_idempotent(confirmed: bool) {
    let config = durable_state_config("recurring-trigger-steer-cut");
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config,
            &[],
        )
        .await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Every).await;
    let state = runtime.clone();
    let due = trigger.next_run_at_ms();
    let firing = tokio::spawn(async move { state.fire_due_agent_triggers(due).await });
    wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !runtime
            .owned
            .provider_store
            .structured_prompt_io_in_flight(&run_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Submit command must reach the mailbox");
    if !confirmed {
        let session = runtime.owned.session_snapshot(&session_id).unwrap();
        runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &agent_id)
            .unwrap();
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), firing)
        .await
        .unwrap()
        .unwrap();
    let events = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    let settled = runtime.owned.session_snapshot(&session_id).unwrap();
    let expected = settled
        .agent_triggers()
        .iter()
        .find(|known| known.id() == trigger.id())
        .unwrap()
        .clone();
    assert_eq!(expected.fired(), 1);
    let cut = events
        .iter()
        .rposition(|event| {
            event.kind == "session.updated" && event.payload["reason"] == "agent_trigger_fired"
        })
        .unwrap()
        + 1;
    let (restarted, _) =
        restart_from_log_cut(&events, cut, "recurring-trigger-steer-restart").await;
    restarted.owned.reconcile_inactive_local_steers();
    let recovered = restarted.owned.session_snapshot(&session_id).unwrap();
    let actual = recovered
        .agent_triggers()
        .iter()
        .find(|known| known.id() == trigger.id())
        .unwrap();
    assert_eq!(
        actual.fired(),
        expected.fired(),
        "a settled recurring firing must not count twice"
    );
    assert_eq!(actual.next_run_at_ms(), expected.next_run_at_ms());
}

// MP-08/MP-09/MP-10: the same stop while restart recovery drops a held
// steer; recovery must be safe to run again after every partial write.
#[tokio::test]
async fn restart_recovery_of_a_held_steer_survives_a_stop_between_its_writes() {
    let config = durable_state_config("trigger-steer-held");
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config,
            &[],
        )
        .await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let state = runtime.clone();
    let due = trigger.next_run_at_ms();
    let firing = tokio::spawn(async move { state.fire_due_agent_triggers(due).await });
    wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !runtime
            .owned
            .provider_store
            .structured_prompt_io_in_flight(&run_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Submit command must reach the mailbox");
    // The kernel stops here, with the steer handed over and unacknowledged.
    let crashed = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    firing.abort();
    let (first_restart, _) =
        restart_from_log_cut(&crashed, crashed.len(), "trigger-steer-held-1").await;
    first_restart.owned.reconcile_inactive_local_steers();
    let remembered = first_restart
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    assert_eq!(
        remembered
            .trigger_deliveries()
            .iter()
            .map(|delivery| (delivery.state(), delivery.origin(), delivery.agent_id()))
            .collect::<Vec<_>>(),
        vec![(
            crate::session::TriggerDeliveryState::NotConfirmed,
            crate::session::PromptOrigin::Schedule,
            agent_id.as_str()
        )],
        "a firing the restart could not confirm is remembered for the person to resend"
    );
    let recovery = first_restart
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    for cut in final_trigger_steer_writes(&recovery) {
        let (second, _) = restart_from_log_cut(&recovery, cut, "trigger-steer-held-2").await;
        assert_restart_cannot_refire(&second, &agent_id, &format!("recovery log cut at {cut}"));
    }
}

fn trigger_prompt_history(
    runtime: &KernelRuntimeState,
    session_id: &str,
) -> Vec<crate::history::HistoryEvent> {
    runtime
        .owned
        .operational_history_store
        .query_events(crate::history::HistoryEventQuery {
            session_id: Some(session_id.to_string()),
            kind: Some("user_prompt".to_string()),
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.metadata.get("prompt_origin") == Some(&serde_json::json!("schedule")))
        .collect()
}

pub(in crate::runtime::state) async fn durable_unconfirmed_trigger_delivery(
    tag: &str,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    crate::config::DaemonConfig,
    String,
    String,
    String,
) {
    durable_unconfirmed_trigger_delivery_with_config(durable_state_config(tag)).await
}

pub(in crate::runtime::state) async fn durable_unconfirmed_trigger_delivery_with_config(
    config: crate::config::DaemonConfig,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    crate::config::DaemonConfig,
    String,
    String,
    String,
) {
    use crate::session::TriggerDelivery;
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config.clone(),
            &[],
        )
        .await;
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    runtime
        .owned
        .session_store
        .write()
        .settle_steered_firing(
            &session_id,
            Some(trigger.id()),
            crate::session::unix_epoch_ms(),
            Some(TriggerDelivery::not_confirmed(
                "original-firing",
                trigger.id(),
                &agent_id,
                crate::session::PromptOrigin::Schedule,
                "Resend this firing",
                AgentTriggerBusyPolicy::Queue,
                crate::session::unix_epoch_ms(),
            )),
        )
        .unwrap();
    runtime
        .owned
        .persist_agent_trigger_session(&session_id, "test_unconfirmed_firing")
        .unwrap();
    (_worktree, runtime, config, session_id, agent_id, run_id)
}

// MP-08/MP-10/MP-11: each log prefix must distinguish a reserved resend
// from a replacement prompt that has actually been durably admitted.
#[tokio::test]
async fn resend_log_cut_keeps_unadmitted_firings_resendable() {
    use crate::session::TriggerDeliveryState;
    let (_worktree, runtime, _, session_id, agent_id, _) =
        durable_unconfirmed_trigger_delivery("trigger-resend-cut").await;
    let before = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap()
        .len();
    let owner = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    runtime
        .resend_trigger_delivery(
            crate::local::ResendTriggerDeliveryRequest {
                session_id: session_id.clone(),
                prompt_id: "original-firing".into(),
                visitor: None,
            },
            owner.owner_user_id(),
        )
        .await
        .unwrap();
    let events = runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .unwrap();
    let admission = events
        .iter()
        .enumerate()
        .skip(before)
        .find(|(_, event)| {
            event.kind == crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND
        })
        .map(|(index, _)| index)
        .expect("resend must admit a replacement prompt");
    for cut in before..=events.len() {
        let (restarted, _) = restart_from_log_cut(&events, cut, "resend-cut-restart").await;
        let session = restarted.owned.session_snapshot(&session_id).unwrap();
        let expected = if cut > admission {
            TriggerDeliveryState::Resent
        } else {
            TriggerDeliveryState::NotConfirmed
        };
        assert_eq!(
            session.trigger_deliveries()[0].state(),
            expected,
            "log cut at {cut}: only durable prompt admission may consume a resend"
        );
        let result = restarted
            .resend_trigger_delivery(
                crate::local::ResendTriggerDeliveryRequest {
                    session_id: session_id.clone(),
                    prompt_id: "original-firing".into(),
                    visitor: None,
                },
                owner.owner_user_id(),
            )
            .await;
        assert_eq!(
            result.is_ok(),
            cut <= admission,
            "log cut at {cut}: only unadmitted firings may be resent"
        );
        let session = restarted.owned.session_snapshot(&session_id).unwrap();
        let (_, queued) = restarted
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        assert_eq!(
            queued.len(),
            1,
            "each prefix admits exactly one replacement"
        );
    }
}

#[tokio::test]
async fn resend_admission_survives_stale_sessions_completed_prompts_and_snapshots() {
    use crate::session::TriggerDeliveryState::{NotConfirmed, Resent};
    for (stale_event, snapshot) in [(false, false), (true, false), (false, true), (true, true)] {
        let (_worktree, runtime, config, session_id, agent_id, _) =
            durable_unconfirmed_trigger_delivery("resend-stale-state").await;
        let owner = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        let request = crate::local::ResendTriggerDeliveryRequest {
            session_id: session_id.clone(),
            prompt_id: "original-firing".into(),
            visitor: None,
        };
        runtime
            .resend_trigger_delivery(request.clone(), owner.owner_user_id())
            .await
            .unwrap();
        let session = runtime.owned.session_snapshot(&session_id).unwrap();
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        runtime
            .owned
            .prompt_state_owner
            .remove_queued_prompt(&session, &agent_id, queued.front().unwrap().id())
            .unwrap();
        runtime
            .owned
            .mirror_prompt_owner_agent_state(&session_id, &agent_id)
            .unwrap();
        // A projection captured before the admission update must not
        // override the durable receipt, even without a queued replacement.
        runtime
            .owned
            .session_store
            .write()
            .move_trigger_delivery(&session_id, "original-firing", Resent, NotConfirmed)
            .unwrap();
        if stale_event {
            runtime
                .owned
                .persist_agent_trigger_session(&session_id, "stale_resend_projection")
                .unwrap();
        }
        if snapshot {
            runtime
                .with_app_side_effect(|app| app.save_durable_state_snapshot())
                .await
                .unwrap();
        }
        // Copy the committed SQLite state (including its checkpoint) to
        // simulate a restart without the original fixture's live lease.
        let mut restart_config = config.clone();
        let restart_path = config
            .test_state_dir()
            .join("resend-snapshot-copy.db")
            .display()
            .to_string();
        rusqlite::Connection::open(runtime.owned.durable_state_store.path())
            .unwrap()
            .execute("VACUUM INTO ?1", rusqlite::params![restart_path])
            .unwrap();
        restart_config.user_config.state.path = Some(restart_path);
        let app = crate::app::DaemonApp::bootstrap(restart_config).unwrap();
        let restarted = super::super::local_prompt_dispatch_runtime::tests::owned_runtime_state(
            &Arc::new(tokio::sync::Mutex::new(app)),
        )
        .await;
        assert_eq!(
            restarted
                .owned
                .session_snapshot(&session_id)
                .unwrap()
                .trigger_deliveries()[0]
                .state(),
            Resent
        );
        assert!(
            restarted
                .resend_trigger_delivery(request, owner.owner_user_id())
                .await
                .is_err(),
            "completed admission must remain consumed (stale={stale_event}, snapshot={snapshot})"
        );
    }
}

#[tokio::test]
async fn resend_admission_failure_rolls_back_receipt_and_allows_one_retry() {
    use crate::session::TriggerDeliveryState::{NotConfirmed, Resent};
    for idle in [false, true] {
        let (_worktree, runtime, _, session_id, agent_id, run_id) =
            durable_unconfirmed_trigger_delivery("resend-admission-failure").await;
        let owner = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        if idle {
            let session = runtime.owned.session_snapshot(&session_id).unwrap();
            runtime
                .owned
                .prompt_state_owner
                .complete_active_prompt_only(&session, &agent_id)
                .unwrap();
            runtime
                .owned
                .mirror_prompt_owner_agent_state(&session_id, &agent_id)
                .unwrap();
            install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
        }

        let request = crate::local::ResendTriggerDeliveryRequest {
            session_id: session_id.clone(),
            prompt_id: "original-firing".into(),
            visitor: None,
        };
        let before = runtime
            .owned
            .durable_state_store
            .load_events_after(0)
            .unwrap()
            .len();
        let connection =
            rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER reject_resend_receipt BEFORE INSERT ON durable_trigger_resends
            BEGIN SELECT RAISE(FAIL, 'injected resend admission failure'); END;",
            )
            .unwrap();
        let error = runtime
            .resend_trigger_delivery(request.clone(), owner.owner_user_id())
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("injected resend admission failure"));
        assert!(!runtime
            .owned
            .durable_state_store
            .trigger_resend_admitted(&session_id, "original-firing")
            .unwrap());
        assert_eq!(
            runtime
                .owned
                .session_snapshot(&session_id)
                .unwrap()
                .trigger_deliveries()[0]
                .state(),
            NotConfirmed
        );
        let events = runtime
            .owned
            .durable_state_store
            .load_events_after(0)
            .unwrap();
        assert!(
            !events
                .iter()
                .skip(before)
                .any(|event| event.kind
                    == crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND),
            "failed receipt must roll back its prompt admission event too"
        );
        let session = runtime.owned.session_snapshot(&session_id).unwrap();
        let (active, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        assert!(
            queued.is_empty(),
            "failed admission must discard the phantom queue entry"
        );
        assert_eq!(
            active.is_none(),
            idle,
            "idle admission must roll back its phantom active prompt"
        );
        connection
            .execute_batch("DROP TRIGGER reject_resend_receipt;")
            .unwrap();
        runtime
            .resend_trigger_delivery(request.clone(), owner.owner_user_id())
            .await
            .unwrap();
        assert!(runtime
            .owned
            .durable_state_store
            .trigger_resend_admitted(&session_id, "original-firing")
            .unwrap());
        let session = runtime.owned.session_snapshot(&session_id).unwrap();
        assert_eq!(session.trigger_deliveries()[0].state(), Resent);
        let (active, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        if idle {
            assert!(
                active.is_some(),
                "idle retry must start through normal admission"
            );
            assert!(queued.is_empty());
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let finished = runtime
                        .owned
                        .provider_store
                        .drain_finished_structured_prompt_submit_jobs();
                    if !finished.is_empty() {
                        assert_eq!(finished.len(), 1, "retry must dispatch exactly once");
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(trigger_prompt_history(&runtime, &session_id).len(), 1);
        } else {
            assert_eq!(queued.len(), 1, "retry must admit one queued replacement");
        }
        assert!(runtime
            .resend_trigger_delivery(request, owner.owner_user_id())
            .await
            .is_err());
    }
}

// The firing is in the transcript, labelled with its origin, before the
// provider has the message, so it exists even if the kernel stops first.
#[tokio::test]
async fn trigger_steer_is_in_the_transcript_before_the_provider_write() {
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        runtime_with_active_prompt().await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "slow-ack");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    let state = runtime.clone();
    let due = trigger.next_run_at_ms();
    let firing = tokio::spawn(async move { state.fire_due_agent_triggers(due).await });
    wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !runtime
            .owned
            .provider_store
            .structured_prompt_io_in_flight(&run_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Submit command must reach the mailbox");
    assert_eq!(
        trigger_prompt_history(&runtime, &session_id).len(),
        1,
        "the labelled firing must be recorded while the provider still holds the write"
    );
    firing.abort();
}

async fn unconfirmed_trigger_steer() -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    crate::session::TriggerDelivery,
) {
    let (worktree, runtime, session_id, agent_id, _, _, run_id) =
        runtime_with_active_prompt().await;
    install_slow_structured_run(&runtime, &session_id, &agent_id, &run_id, "ack-lost");
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime.fire_due_agent_triggers(trigger.next_run_at_ms()),
    )
    .await
    .expect("the firing must settle");
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let delivery = session
        .trigger_deliveries()
        .first()
        .cloned()
        .expect("an unconfirmed steer must be remembered for the person to resend");
    (worktree, runtime, session_id, agent_id, delivery)
}

// An unconfirmed firing says so and can be resent exactly once, as one
// more turn that follows the trigger's busy policy.
#[tokio::test]
async fn unconfirmed_trigger_steer_is_resent_exactly_once() {
    let (_worktree, runtime, session_id, agent_id, delivery) = unconfirmed_trigger_steer().await;
    assert_eq!(
        delivery.state(),
        crate::session::TriggerDeliveryState::NotConfirmed
    );
    assert_eq!(delivery.origin(), crate::session::PromptOrigin::Schedule);
    assert_eq!(delivery.busy_policy(), AgentTriggerBusyPolicy::Steer);
    let owner = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    let resend = |runtime: &KernelRuntimeState| {
        let request = crate::local::ResendTriggerDeliveryRequest {
            session_id: session_id.clone(),
            prompt_id: delivery.prompt_id().to_string(),
            visitor: None,
        };
        let runtime = runtime.clone();
        let owner_user_id = owner.owner_user_id().to_string();
        async move {
            runtime
                .resend_trigger_delivery(request, &owner_user_id)
                .await
        }
    };
    let submits = || {
        runtime
            .owned
            .provider_store
            .drain_finished_structured_prompt_submit_jobs()
            .len()
    };
    submits();
    resend(&runtime).await.expect("the first resend succeeds");
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    assert_eq!(
        session.trigger_deliveries()[0].state(),
        crate::session::TriggerDeliveryState::Resent
    );
    assert!(
        resend(&runtime).await.is_err(),
        "a second resend must not send it again"
    );
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    let resent_firings = active
        .iter()
        .chain(queued.iter())
        .filter(|prompt| prompt.prompt() == delivery.prompt())
        .count()
        + session
            .trigger_deliveries()
            .iter()
            .filter(|known| known.prompt_id() != delivery.prompt_id())
            .count();
    assert_eq!(resent_firings, 1, "exactly one more delivery");
    assert_eq!(
        trigger_prompt_history(&runtime, &session_id).len(),
        2,
        "the resend shows as one more labelled prompt"
    );
}

// MP-08/MP-09/MP-10: a steer whose acknowledgement is lost may already be
// with the provider, so the agent must see the firing once, never twice.
#[tokio::test]
async fn trigger_steer_with_lost_acknowledgement_is_not_replayed() {
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        runtime_with_active_prompt().await;
    let request = crate::provider::LaunchProviderRequest::new(
        &session_id,
        "dev-stub",
        "slow-structured",
        "default",
        "model",
    )
    .with_agent_id(&agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        &run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "ack-lost".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime.owned.provider_run_projection.update(run);
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime.fire_due_agent_triggers(trigger.next_run_at_ms()),
    )
    .await
    .expect("the firing must settle");
    let submits = || {
        runtime
            .owned
            .provider_store
            .drain_finished_structured_prompt_submit_jobs()
            .len()
    };
    assert_eq!(submits(), 1, "the provider is shown the steer once");
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(
        queued.is_empty(),
        "an unconfirmed steer must not stay queued for a second delivery"
    );
    assert!(session
        .durable_runtime_snapshot()
        .queued_prompts_for_agent(&agent_id)
        .is_none_or(|prompts| prompts.is_empty()));
    assert!(session.agent_triggers().is_empty());
    runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &agent_id)
        .unwrap();
    runtime
        .spawn_idle_local_prompt_queue_promotion(&session_id, &agent_id)
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(submits(), 0, "the next turn must not send the firing again");
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (active, _) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(
        active.is_none(),
        "the next turn must not replay the steered firing"
    );
}

// MP-08/MP-09/MP-10: mailbox admission is not provider acceptance.
#[tokio::test]
async fn trigger_steer_rejected_after_mailbox_admission_runs_on_next_turn() {
    let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
        runtime_with_active_prompt().await;
    let original_run = runtime.owned.provider_store.get_run(&run_id).unwrap();
    let request = crate::provider::LaunchProviderRequest::new(
        &session_id,
        "codex",
        "codex",
        "default",
        "gpt-6-luna",
    )
    .with_agent_id(&agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        &run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "rejected-after-mailbox".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime.owned.provider_run_projection.update(run);
    let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
    runtime
        .fire_due_agent_triggers(trigger.next_run_at_ms())
        .await;
    // The actor accepts Submit in its mailbox, then its Codex adapter
    // rejects it because there is no live native turn/runtime.
    let finished = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let mut jobs = runtime
                .owned
                .provider_store
                .drain_finished_structured_prompt_submit_jobs();
            if let Some(job) = jobs.pop() {
                break job;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        finished.result.is_err(),
        "the actor must reject after enqueue succeeds"
    );
    runtime
        .owned
        .provider_store
        .schedule_finished_structured_prompt_submit_retry(finished);
    runtime.reap_structured_prompt_jobs_and_dispatch();
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (_, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert_eq!(
        queued.len(),
        1,
        "the rejected one-shot firing must remain pending"
    );
    assert_eq!(queued[0].agent_trigger_id(), Some(trigger.id()));
    assert_eq!(
        session
            .durable_runtime_snapshot()
            .queued_prompts_for_agent(&agent_id)
            .unwrap()
            .len(),
        1
    );
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(original_run.clone());
    runtime.owned.provider_run_projection.update(original_run);
    runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &agent_id)
        .unwrap();
    runtime
        .spawn_idle_local_prompt_queue_promotion(&session_id, &agent_id)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let session = runtime.owned.session_snapshot(&session_id).unwrap();
            let (active, queued) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, &agent_id);
            if let Some(active) = active {
                assert_eq!(active.agent_trigger_id(), Some(trigger.id()));
                assert!(queued.is_empty());
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("retained firing must start on the next turn");
}

#[tokio::test]
async fn trigger_disabled_while_an_earlier_claim_is_blocked_is_not_admitted() {
    for reenable in [false, true] {
        let (_worktree, runtime, session_id, agent_id, _, _, run_id) =
            runtime_with_active_prompt().await;
        let first = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Every).await;
        let second = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
        let held = runtime.provider_runtime_lanes.acquire(&run_id).await;
        let firing_runtime = runtime.clone();
        let due = first.next_run_at_ms().max(second.next_run_at_ms());
        let firing = tokio::spawn(async move { firing_runtime.fire_due_agent_triggers(due).await });
        wait_for_queued_firing(&runtime, &session_id, &agent_id).await;
        let owner = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        for enabled in [Some(false), reenable.then_some(true)]
            .into_iter()
            .flatten()
        {
            runtime
                .update_agent_trigger(
                    crate::local::UpdateAgentTriggerRequest {
                        session_id: session_id.clone(),
                        trigger_id: second.id().into(),
                        busy_policy: None,
                        prompt: None,
                        enabled: Some(enabled),
                        new_key: false,
                        visitor_access: None,
                        open_to_everybody: None,
                    },
                    owner.owner_user_id(),
                )
                .await
                .unwrap();
        }
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(5), firing)
            .await
            .unwrap()
            .unwrap();
        let snapshot = runtime.owned.session_snapshot(&session_id).unwrap();
        let second = snapshot
            .agent_triggers()
            .iter()
            .find(|t| t.id() == second.id())
            .expect("an invalidated one-shot claim must not delete its trigger");
        assert_eq!(second.enabled(), reenable);
        assert_eq!(second.fired(), 0);
        assert_eq!(second.coalesced(), 0);
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&snapshot, &agent_id);
        assert!(queued
            .iter()
            .all(|p| p.agent_trigger_id() != Some(second.id())));
    }
}
#[tokio::test]
async fn trigger_stale_claim_cannot_queue_after_disable_or_disable_then_enable() {
    for reenable in [false, true] {
        let (_worktree, runtime, session_id, agent_id, _, _, _) =
            runtime_with_active_prompt().await;
        let trigger = schedule(&runtime, &session_id, &agent_id, AgentTriggerRepeat::Once).await;
        let owner = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        runtime
            .update_agent_trigger(
                crate::local::UpdateAgentTriggerRequest {
                    session_id: session_id.clone(),
                    trigger_id: trigger.id().into(),
                    busy_policy: Some(AgentTriggerBusyPolicy::Queue),
                    prompt: None,
                    enabled: None,
                    new_key: false,
                    visitor_access: None,
                    open_to_everybody: None,
                },
                owner.owner_user_id(),
            )
            .await
            .unwrap();
        let claims = runtime
            .owned
            .session_store
            .write()
            .claim_due_agent_triggers(trigger.next_run_at_ms());
        assert_eq!(claims.len(), 1);
        for enabled in [Some(false), reenable.then_some(true)]
            .into_iter()
            .flatten()
        {
            runtime
                .update_agent_trigger(
                    crate::local::UpdateAgentTriggerRequest {
                        session_id: session_id.clone(),
                        trigger_id: trigger.id().into(),
                        busy_policy: None,
                        prompt: None,
                        enabled: Some(enabled),
                        new_key: false,
                        visitor_access: None,
                        open_to_everybody: None,
                    },
                    owner.owner_user_id(),
                )
                .await
                .unwrap();
        }
        runtime.fire_agent_trigger(&claims[0]).await.unwrap();
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        assert!(
            queued.is_empty(),
            "a disabled or invalidated claim cannot admit a prompt"
        );
    }
}
