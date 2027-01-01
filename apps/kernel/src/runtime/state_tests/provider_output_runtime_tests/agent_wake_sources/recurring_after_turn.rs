//! Row 619: an agent that arms "every N" has made a schedule on itself. After the turn that armed
//! it ends, each fire wakes the agent and the schedule stays armed for the next one.
use super::super::child_finished::{team_with, Team};
use super::*;
#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;

mod send_point;

/// Arms a recurring check-in every minute in the child's turn; `before_end` fires it at those
/// times while the turn still runs. Then the turn ends normally.
async fn arm_and_end_turn(team: &Team, now: u64, before_end: &[u64]) -> AgentWake {
    let store = &team.runtime.owned.durable_state_store;
    let wake = arm_recurring(team, now, "heartbeat");
    for at in before_end {
        store
            .agent_lifecycle(Operation::FireWakes { now: now + at })
            .unwrap();
        Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
            .await
            .unwrap();
    }
    end_child_turn(team).await;
    wake
}

/// Arms a recurring check-in every minute, labelled `label`, in the child's turn.
fn arm_recurring(team: &Team, now: u64, label: &str) -> AgentWake {
    let mut wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        "timer",
        label.into(),
        now,
    );
    wake.state = "scheduled".into();
    wake.next_due_ms = Some(now + 60_000);
    wake.interval_ms = Some(60_000);
    team.runtime.arm_wake_source(&team.task, &wake).unwrap();
    wake
}

/// The child's turn ends normally.
async fn end_child_turn(team: &Team) {
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: None,
                    bytes: b"Armed a check-in every minute.".to_vec(),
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
    team.runtime
        .owned
        .complete_local_prompt_without_advance(&team.room, &team.child, Some(&team.child_run))
        .unwrap();
    team.runtime
        .owned
        .settle_agent_task(
            &team.room,
            &team.child,
            &team.child_prompt,
            &team.child_run,
            false,
        )
        .expect("the turn end is accepted");
}

fn timer_turns(
    team: &Team,
    wake: &AgentWake,
) -> Vec<crate::durable_state::agent_lifecycle::InboxEvent> {
    team.runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .filter(|e| {
            e.source_id == wake.id
                && e.prompt_id
                    .as_deref()
                    .is_some_and(|prompt| prompt != team.child_prompt.id())
        })
        .collect()
}

async fn wait_for_timer_turn(team: &Team, wake: &AgentWake) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while timer_turns(team, wake).is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

fn inbox_summary(team: &Team) -> Vec<(String, String, Option<String>, serde_json::Value)> {
    team.runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .map(|e| (e.kind, e.state, e.prompt_id, e.payload))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recurring_timer_fire_after_the_turn_wakes_the_agent_and_stays_scheduled() {
    let team = team_with("recurring-after-turn", None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;

    store
        .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
        .unwrap();
    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();
    wait_for_timer_turn(&team, &wake).await;
    assert!(
        !timer_turns(&team, &wake).is_empty(),
        "the fire after the turn starts the agent's turn: tasks {:?}; events {:?}",
        store
            .agent_tasks(Some(&team.room), Some(&team.child))
            .unwrap()
            .iter()
            .map(|t| (t.task_id.clone(), t.state.clone()))
            .collect::<Vec<_>>(),
        inbox_summary(&team)
    );
    let armed = store.agent_wake(&wake.id).unwrap().unwrap();
    assert_eq!(
        (armed.state.as_str(), armed.next_due_ms),
        ("scheduled", Some(now + 120_000)),
        "the schedule stays armed for its next fire: {armed:?}"
    );
}

/// Review of #1889: the timer fires while the turn that armed it still runs (no wait), and the
/// next interval counts on that queued fire. When the turn ends normally, the queued fire wakes
/// the agent with its count; it is not retired with the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recurring_fire_queued_during_its_turn_wakes_the_agent_after_the_turn() {
    let team = team_with("recurring-mid-turn", None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[60_000, 120_500]).await;

    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();
    wait_for_timer_turn(&team, &wake).await;
    let turns = timer_turns(&team, &wake);
    assert_eq!(
        turns.len(),
        1,
        "the fire queued during the turn wakes the agent once: {:?}",
        inbox_summary(&team)
    );
    assert_eq!(turns[0].payload["missed_fires"], 1, "{:?}", turns[0]);
    let armed = team
        .runtime
        .owned
        .durable_state_store
        .agent_wake(&wake.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        (armed.state.as_str(), armed.next_due_ms),
        ("scheduled", Some(now + 180_000)),
        "{armed:?}"
    );
}

/// Review of #1889: once the person cancels the schedule the turn left, no further turn starts
/// for it: neither from a fire queued before the cancel nor from the cancellation itself.
async fn owner_cancel_starts_no_turn(label: &str, queued_tick: bool) {
    let team = team_with(label, None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;
    if queued_tick {
        store
            .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
            .unwrap();
    }
    let owner = store
        .agent_tasks(Some(&team.room), Some(&team.child))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == team.task.task_id)
        .unwrap()
        .owner_user_id;
    store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: wake.id.clone(),
            room: team.room.clone(),
            owner,
        })
        .unwrap();
    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert_eq!(
        store.agent_wake(&wake.id).unwrap().unwrap().state,
        "cancelled"
    );
    assert!(
        timer_turns(&team, &wake).is_empty(),
        "a cancelled schedule starts no turn: {:?}",
        inbox_summary(&team)
    );
    let deliverable: Vec<_> = store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == wake.id && e.state == "pending")
        .collect();
    assert!(
        deliverable.is_empty(),
        "nothing of it waits to wake the agent: {deliverable:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_cancel_starts_no_turn_cases() {
    {
        eprintln!("case: the_person_cancelling_an_idle_schedule_starts_no_turn");
        owner_cancel_starts_no_turn("recurring-cancel-idle", false).await;
    }
    {
        eprintln!("case: the_person_cancelling_a_schedule_with_a_queued_fire_starts_no_turn");
        owner_cancel_starts_no_turn("recurring-cancel-queued", true).await;
    }
}

/// Review of #1889 (round 3): the person cancels the schedule after a fire was admitted for a
/// turn and before that turn started. A refusal that would hand the fire back to the queue (a
/// busy refusal, or a steer the ended turn never read) retires it instead: no turn starts.
async fn admitted_fire_then_cancel_starts_no_turn(label: &str, steer: bool) {
    let team = team_with(label, None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;
    store
        .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
        .unwrap();
    let fire = store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == wake.id && e.state == "pending")
        .expect("the fire is queued");
    let prompt = format!("agent-event-{}-{}", team.child, fire.sequence);
    store
        .agent_lifecycle(Operation::Attempt {
            room: team.room.clone(),
            agent: team.child.clone(),
            sequence: fire.sequence,
            prompt,
            target: steer.then(|| team.child_prompt.id().to_string()),
            run: None,
            now: now + 60_001,
            work: None,
            through: fire.sequence,
        })
        .unwrap();
    let owner = store
        .agent_tasks(Some(&team.room), Some(&team.child))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == team.task.task_id)
        .unwrap()
        .owner_user_id;
    store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: wake.id.clone(),
            room: team.room.clone(),
            owner,
        })
        .unwrap();
    // A busy refusal is a rejected receipt; a steer accepted after its turn settled is never read.
    let Outcome::Event(refused) = store
        .agent_lifecycle(Operation::Receipt {
            room: team.room.clone(),
            agent: team.child.clone(),
            sequence: fire.sequence,
            state: if steer { "accepted" } else { "rejected" }.into(),
            now: now + 60_002,
        })
        .unwrap()
    else {
        panic!("receipt");
    };
    assert_eq!(refused.state, "expired", "{refused:?}");
    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let deliverable: Vec<_> = store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == wake.id && e.state == "pending")
        .collect();
    assert!(
        deliverable.is_empty(),
        "nothing of the cancelled schedule waits to wake the agent: {deliverable:?}"
    );
    let started: Vec<_> = store
        .agent_tasks(Some(&team.room), Some(&team.child))
        .unwrap()
        .into_iter()
        .filter(|t| t.task_id != team.task.task_id)
        .map(|t| (t.task_id, t.state))
        .collect();
    assert!(
        started.is_empty(),
        "a cancelled schedule starts no turn: {started:?}; events {:?}",
        inbox_summary(&team)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admitted_fire_then_cancel_starts_no_turn_cases() {
    {
        eprintln!("case: a_busy_refusal_after_the_person_cancels_retires_the_admitted_fire");
        admitted_fire_then_cancel_starts_no_turn("recurring-cancel-refused", false).await;
    }
    {
        eprintln!("case: an_unread_steer_after_the_person_cancels_retires_the_fire");
        admitted_fire_then_cancel_starts_no_turn("recurring-cancel-unread-steer", true).await;
    }
}

/// Review of #1889 (round 4): a fire admitted for a turn whose dispatch waits for the provider
/// lane, and the person cancels the schedule before that dispatch reaches the provider. Before
/// the lane opens, `meanwhile` happens. Once it opens nothing is sent: the fire is retired, no
/// turn starts or reads it, and the agent is left idle.
async fn a_fire_cancelled_before_its_send_starts_no_turn(label: &str, meanwhile: Meanwhile) {
    let team = team_with(label, None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;
    let lanes = &team.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&team.child_run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&team.child_run);
    store
        .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
        .unwrap();
    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .expect("the fire's dispatch waits for the provider lane");
    let fire = store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == wake.id)
        .expect("the fire was admitted");
    assert_eq!(
        (fire.state.as_str(), fire.submit_epoch),
        ("submitting", None),
        "admitted, not yet sent: {fire:?}"
    );
    let owner = team.task.owner_user_id.clone();
    store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: wake.id.clone(),
            room: team.room.clone(),
            owner,
        })
        .unwrap();
    match meanwhile {
        Meanwhile::Nothing => {}
        Meanwhile::Restart => {
            team.runtime.recover_durable_runtime_after_restart().await;
        }
        // The delivery window ends while the dispatch still waits: the sweep finds the
        // prompt active and records that the turn took the fire.
        Meanwhile::DeliveryWindowEnds => team
            .runtime
            .settle_interrupted_deliveries(
                crate::session::unix_epoch_ms()
                    + crate::durable_state::agent_lifecycle::DELIVERY_TIMEOUT_MS
                    + 1,
            )
            .unwrap(),
    }
    drop(held);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;

    let after = store
        .agent_inbox_event(fire.sequence)
        .unwrap()
        .expect("the fire stays recorded")
        .0;
    assert_eq!(
        (after.state.as_str(), after.submit_epoch),
        ("expired", None),
        "the cancelled fire was never sent: {:?}",
        inbox_summary(&team)
    );
    let started: Vec<_> = store
        .agent_tasks(Some(&team.room), Some(&team.child))
        .unwrap()
        .into_iter()
        .filter(|t| t.task_id != team.task.task_id)
        .map(|t| (t.task_id, t.state))
        .collect();
    assert!(
        started.is_empty(),
        "the cancelled fire starts no turn: {started:?}; events {:?}",
        inbox_summary(&team)
    );
    let session = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let active = team
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &team.child)
        .map(|p| (p.id().to_string(), p.status()));
    assert_eq!(active, None, "the agent is left idle");
}

enum Meanwhile {
    Nothing,
    Restart,
    DeliveryWindowEnds,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fire_cancelled_before_its_send_starts_no_turn_cases() {
    {
        eprintln!("case: a_fire_the_person_cancels_while_it_waits_for_the_provider_is_never_sent");
        a_fire_cancelled_before_its_send_starts_no_turn(
            "recurring-cancel-before-send",
            Meanwhile::Nothing,
        )
        .await;
    }
    {
        eprintln!("case: a_fire_cancelled_before_its_send_is_never_sent_after_a_restart");
        a_fire_cancelled_before_its_send_starts_no_turn(
            "recurring-cancel-before-send-restart",
            Meanwhile::Restart,
        )
        .await;
    }
    {
        eprintln!("case: a_cancelled_fire_the_delivery_sweep_counts_as_taken_is_never_sent");
        a_fire_cancelled_before_its_send_starts_no_turn(
            "recurring-cancel-before-send-sweep",
            Meanwhile::DeliveryWindowEnds,
        )
        .await;
    }
}

/// Row 12 of the #1889 cancel-path table: the child is a leased agent, so its fire's turn is
/// relayed to the worker. The relay waits for the leased agent's lane, and the person cancels
/// the schedule meanwhile. When the lane opens the home relays nothing: the worker gets no
/// prompt, the fire is retired, no turn starts or acknowledges it, and the agent is left idle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leased_fire_the_person_cancels_before_its_relay_never_reaches_the_worker() {
    const RELAY_URL: &str = "ws://127.0.0.1:43181";
    let team = team_with("recurring-cancel-before-relay", None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;
    let worker = crate::config::DaemonConfig::for_tests();
    let leased = "leased-recurring-cancel-before-relay";
    team.runtime
        .owned
        .agent_store
        .bind_remote_execution(
            &team.child,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: worker.daemon_id.clone(),
                worker_machine_id: worker.host_machine_id.clone(),
                execution_lease_id: "lease-recurring-cancel-before-relay".into(),
                leased_agent_id: leased.into(),
                // A live worker run: the relay needs no account step first.
                active_worker_provider_run_id: Some("worker-run-before-relay".into()),
                relay_url: Some(RELAY_URL.into()),
                relay_token: Some("recurring-cancel-before-relay-token".into()),
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let (outgoing, mut peer_requests, _events) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = team.runtime.owned.relay_state().write().await;
        relay.test_set_connected_sender(outgoing, RELAY_URL);
        relay.remember_peer_public_key(&worker.daemon_id, worker.relay_public_key.clone());
    }
    let lane = team.runtime.leased_agent_operations.lock(leased).await;
    store
        .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
        .unwrap();
    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();
    let fire = store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == wake.id)
        .expect("the fire was admitted");
    let prompt = fire
        .prompt_id
        .clone()
        .expect("the fire has its turn's prompt");
    let stages = || {
        crate::runtime::state::remote_prompt_dispatch_execution_runtime::remote_prompt_dispatch_test_stages(
            &prompt,
        )
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !stages().contains("leased_agent_lane_wait_started") {
        assert!(
            std::time::Instant::now() < deadline,
            "the relay waits for the leased agent's lane: stages {}; events {:?}",
            stages(),
            inbox_summary(&team)
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        (fire.state.as_str(), fire.submit_epoch),
        ("submitting", None),
        "admitted, not yet relayed: {fire:?}"
    );
    store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: wake.id.clone(),
            room: team.room.clone(),
            owner: team.task.owner_user_id.clone(),
        })
        .unwrap();
    drop(lane);

    let relayed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Some(envelope) = peer_requests.recv().await {
            let chariox_relay::protocol::RelayEnvelope::DaemonPeerRequest {
                encrypted_request, ..
            } = envelope
            else {
                continue;
            };
            let request: crate::transport::relay_peer::RelayPeerRequest = serde_json::from_slice(
                &crate::transport::relay_crypto::decrypt_payload_for_private_key(
                    &worker.relay_private_key,
                    &encrypted_request,
                )
                .unwrap()
                .plaintext,
            )
            .unwrap();
            if matches!(
                request,
                crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt { .. }
            ) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(
        !relayed,
        "the cancelled fire's turn was relayed to the worker: stages {}",
        stages()
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let active = || {
        let session = team
            .runtime
            .owned
            .session_store
            .get_session(&team.room)
            .unwrap();
        team.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &team.child)
            .map(|p| (p.id().to_string(), p.status()))
    };
    while active().is_some() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let after = store
        .agent_inbox_event(fire.sequence)
        .unwrap()
        .expect("the fire stays recorded")
        .0;
    assert_eq!(
        (after.state.as_str(), after.submit_epoch),
        ("expired", None),
        "the cancelled fire was never relayed: {:?}; stages {}",
        inbox_summary(&team),
        stages()
    );
    let started: Vec<_> = store
        .agent_tasks(Some(&team.room), Some(&team.child))
        .unwrap()
        .into_iter()
        .filter(|t| t.task_id != team.task.task_id)
        .map(|t| (t.task_id, t.state))
        .collect();
    assert!(
        started.is_empty(),
        "the cancelled fire starts no turn: {started:?}; events {:?}",
        inbox_summary(&team)
    );
    assert_eq!(
        active(),
        None,
        "the agent is left idle; stages {}",
        stages()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_recurring_timer_after_turn_wakes_as_guest_while_owners_wakes_as_owner() {
    use crate::runtime::state::owner_consent::OwnerConsent;
    for (guest_turn, expected) in [
        (true, OwnerConsent::Guest),
        (false, OwnerConsent::OwnerAgentAutonomous),
    ] {
        let team = team_with(
            if guest_turn {
                "recurring-guest-after-turn"
            } else {
                "recurring-owner-after-turn"
            },
            None,
            false,
        )
        .await;
        let store = &team.runtime.owned.durable_state_store;
        if guest_turn {
            team.runtime
                .note_someone_writes(
                    &team.room,
                    &team.child,
                    Ok((crate::session::PromptWriter::Guest, None)),
                )
                .expect("guest writes into active turn");
        }
        let now = 500_000_000;
        let wake = arm_recurring(&team, now, "after-turn-check");
        let stored_wake = store.agent_wake(&wake.id).unwrap().expect("stored wake");
        assert_eq!(stored_wake.for_a_guest, guest_turn);
        end_child_turn(&team).await;
        assert_eq!(
            store
                .agent_tasks(Some(&team.room), Some(&team.child))
                .unwrap()
                .iter()
                .find(|t| t.task_id == team.task.task_id)
                .unwrap()
                .state,
            crate::durable_state::agent_lifecycle::ExecutionState::Done
        );
        store
            .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
            .unwrap();
        Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
            .await
            .unwrap();
        wait_for_timer_turn(&team, &wake).await;
        let fired = timer_turns(&team, &wake);
        assert_eq!(fired.len(), 1, "expected one timer turn: {fired:?}");
        if guest_turn {
            assert_eq!(fired[0].payload["for_a_guest"], true);
        } else {
            assert!(fired[0].payload["for_a_guest"].is_null());
        }
        assert_eq!(
            team.runtime.owner_consent_of_agent(&team.child),
            expected,
            "guest_turn={guest_turn}"
        );
    }
}
