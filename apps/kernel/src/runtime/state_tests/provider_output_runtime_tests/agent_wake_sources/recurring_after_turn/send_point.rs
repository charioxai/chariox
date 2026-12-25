//! Review of #1889 (round 9): a timer's cancel is decided at the last point before the send,
//! after every wait: the relay's wait for its state, and a batch that also carries a live
//! message, which is sent without the cancelled fire.
use super::super::super::child_finished::Team;
use super::*;
#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;

/// The worker of a leased child: the home's connected relay reaches it, and every request the
/// home sends it arrives on the returned channel.
struct LeasedChild {
    worker: crate::config::DaemonConfig,
    leased: String,
    requests: tokio::sync::mpsc::Receiver<chariox_relay::protocol::RelayEnvelope>,
}

async fn lease_child(team: &Team, label: &str) -> LeasedChild {
    const RELAY_URL: &str = "ws://127.0.0.1:43182";
    let worker = crate::config::DaemonConfig::for_tests();
    let leased = format!("leased-{label}");
    team.runtime
        .owned
        .agent_store
        .bind_remote_execution(
            &team.child,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: worker.daemon_id.clone(),
                worker_machine_id: worker.host_machine_id.clone(),
                execution_lease_id: format!("lease-{label}"),
                leased_agent_id: leased.clone(),
                // A live worker run: the relay needs no account step first.
                active_worker_provider_run_id: Some(format!("worker-run-{label}")),
                relay_url: Some(RELAY_URL.into()),
                relay_token: Some(format!("{label}-token")),
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let (outgoing, requests, _events) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = team.runtime.owned.relay_state().write().await;
        relay.test_set_connected_sender(outgoing, RELAY_URL);
        relay.remember_peer_public_key(&worker.daemon_id, worker.relay_public_key.clone());
    }
    LeasedChild {
        worker,
        leased,
        requests,
    }
}

impl LeasedChild {
    /// The prompts relayed to the worker within `wait`.
    async fn relayed_prompts(&mut self, wait: std::time::Duration) -> Vec<String> {
        let mut prompts = Vec::new();
        let deadline = tokio::time::Instant::now() + wait;
        while let Ok(Some(envelope)) = tokio::time::timeout_at(deadline, self.requests.recv()).await
        {
            let chariox_relay::protocol::RelayEnvelope::DaemonPeerRequest {
                encrypted_request, ..
            } = envelope
            else {
                continue;
            };
            let request: crate::transport::relay_peer::RelayPeerRequest = serde_json::from_slice(
                &crate::transport::relay_crypto::decrypt_payload_for_private_key(
                    &self.worker.relay_private_key,
                    &encrypted_request,
                )
                .unwrap()
                .plaintext,
            )
            .unwrap();
            if let crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt {
                prompt,
                ..
            } = request
            {
                prompts.push(prompt);
            }
        }
        prompts
    }
}

fn stages(prompt: &str) -> String {
    crate::runtime::state::remote_prompt_dispatch_execution_runtime::remote_prompt_dispatch_test_stages(
        prompt,
    )
}

async fn wait_for_stage(team: &Team, prompt: &str, stage: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !stages(prompt).contains(stage) {
        assert!(
            std::time::Instant::now() < deadline,
            "the relay reaches `{stage}`: stages {}; events {:?}",
            stages(prompt),
            inbox_summary(team)
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

fn cancel_schedule(team: &Team, wake: &AgentWake) {
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: wake.id.clone(),
            room: team.room.clone(),
            owner: team.task.owner_user_id.clone(),
        })
        .unwrap();
}

fn active_prompt(team: &Team) -> Option<(String, crate::session::PromptStatus)> {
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
}

fn other_turns(team: &Team) -> Vec<(String, ExecutionState)> {
    team.runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.room), Some(&team.child))
        .unwrap()
        .into_iter()
        .filter(|t| t.task_id != team.task.task_id)
        .map(|t| (t.prompt_id, t.state))
        .collect()
}

/// Finding 1: the leased relay waits for the relay's state after the leased agent's lane opened,
/// past every earlier check, and the person cancels the schedule meanwhile. When the state opens
/// the home relays nothing: the worker gets no prompt, the fire is retired once, no turn starts,
/// and the agent is left idle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leased_fire_cancelled_while_the_relay_waits_for_its_state_never_reaches_the_worker() {
    let team = team_with("recurring-cancel-relay-state", None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;
    let mut worker = lease_child(&team, "recurring-cancel-relay-state").await;
    let lane = team
        .runtime
        .leased_agent_operations
        .lock(&worker.leased)
        .await;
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
    wait_for_stage(&team, &prompt, "leased_agent_lane_wait_started").await;
    let relay_state = team.runtime.owned.relay_state().write().await;
    drop(lane);
    wait_for_stage(&team, &prompt, "worker_request_enqueue_started").await;
    cancel_schedule(&team, &wake);
    drop(relay_state);

    let relayed = worker
        .relayed_prompts(std::time::Duration::from_secs(3))
        .await;
    assert!(
        relayed.is_empty(),
        "the cancelled fire's turn was relayed to the worker: {relayed:?}; stages {}",
        stages(&prompt)
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while active_prompt(&team).is_some() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let fires: Vec<_> = store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == wake.id)
        .map(|e| (e.sequence, e.state, e.submit_epoch))
        .collect();
    assert_eq!(
        fires,
        vec![(fire.sequence, "expired".to_string(), None)],
        "the cancelled fire is retired once and never relayed: {:?}; stages {}",
        inbox_summary(&team),
        stages(&prompt)
    );
    assert!(
        other_turns(&team).is_empty(),
        "the cancelled fire starts no turn: {:?}",
        other_turns(&team)
    );
    assert_eq!(active_prompt(&team), None, "the agent is left idle");
}

/// Which row of the batch is the fire the person cancels.
#[derive(Clone, Copy)]
enum Cancelled {
    Lead,
    Follower,
}

/// A message and a timer fire wait together for the idle child and are delivered as one prompt.
/// Returns the message's and the fire's sequence.
async fn deliver_message_and_fire(
    team: &Team,
    wake: &AgentWake,
    now: u64,
    cancelled: Cancelled,
) -> (u64, u64) {
    let store = &team.runtime.owned.durable_state_store;
    // Urgent, so it may lead a batch: a queued message only follows a wake.
    let message = || {
        let mut message = crate::durable_state::agent_lifecycle::occurrence(
            &team.room,
            &team.child,
            "peer",
            "short-message",
            "message",
            serde_json::json!({"message": "please also check the build"}),
        );
        message.urgent = true;
        let Outcome::Event(message) = store.agent_lifecycle(Operation::Occur(message)).unwrap()
        else {
            panic!("the message was not recorded")
        };
        message.sequence
    };
    let fire = || {
        store
            .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
            .unwrap();
        store
            .agent_inbox(&team.room, &team.child, 0)
            .unwrap()
            .into_iter()
            .find(|e| e.source_id == wake.id)
            .expect("the timer fired")
            .sequence
    };
    let (message, fire) = match cancelled {
        Cancelled::Lead => {
            let fire = fire();
            (message(), fire)
        }
        Cancelled::Follower => {
            let message = message();
            (message, fire())
        }
    };
    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();
    let rows = store.agent_inbox(&team.room, &team.child, 0).unwrap();
    let prompt_of = |sequence| {
        rows.iter()
            .find(|e| e.sequence == sequence)
            .and_then(|e| e.prompt_id.clone())
    };
    assert!(
        prompt_of(message).is_some() && prompt_of(message) == prompt_of(fire),
        "the message and the fire wake the child as one prompt: {:?}",
        inbox_summary(team)
    );
    (message, fire)
}

/// After the send: the cancelled fire never reached the provider, and the live message is
/// delivered once, in its own prompt, with its receipt.
fn assert_sent_without_the_fire(
    team: &Team,
    message: u64,
    fire: u64,
    prompt: &str,
    sent: &[String],
) {
    let store = &team.runtime.owned.durable_state_store;
    let row = |sequence| store.agent_inbox_event(sequence).unwrap().unwrap().0;
    let (message_row, fire_row) = (row(message), row(fire));
    assert_eq!(
        (
            fire_row.state.as_str(),
            fire_row.submit_epoch,
            fire_row.prompt_id.as_deref()
        ),
        ("expired", None, None),
        "the cancelled fire left the prompt unsent: {:?}",
        inbox_summary(team)
    );
    assert_eq!(
        message_row.prompt_id.as_deref(),
        Some(prompt),
        "the message keeps its delivery: {:?}",
        inbox_summary(team)
    );
    assert!(
        matches!(
            message_row.state.as_str(),
            "submitting" | "accepted" | "acknowledged" | "handled"
        ),
        "the message was sent and keeps its receipt: {message_row:?}"
    );
    assert_eq!(sent.len(), 1, "the message is sent once: {sent:?}");
    assert!(
        sent[0].contains("please also check the build"),
        "the sent prompt carries the message: {sent:?}"
    );
    assert!(
        !sent[0].contains(&format!("Event {fire} (")) && !sent[0].contains("heartbeat"),
        "the sent prompt carries no cancelled fire: {sent:?}"
    );
    assert!(
        other_turns(team).iter().all(|(id, _)| id == prompt),
        "only the message's turn runs: {:?}",
        other_turns(team)
    );
}

/// Finding 2, local child: the batch's dispatch waits for the provider lane and the person
/// cancels the schedule meanwhile. The send carries the message only.
async fn local_batch_sends_no_cancelled_fire(label: &str, cancelled: Cancelled) {
    let team = team_with(label, None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;
    let lanes = &team.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&team.child_run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&team.child_run);
    let (message, fire) = deliver_message_and_fire(&team, &wake, now, cancelled).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .expect("the batch's dispatch waits for the provider lane");
    let prompt = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox_event(message)
        .unwrap()
        .unwrap()
        .0
        .prompt_id
        .unwrap();
    cancel_schedule(&team, &wake);
    drop(held);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while crate::runtime::state::agent_inbox_delivery::sent_prompts_for_test(&prompt).is_empty()
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let sent = crate::runtime::state::agent_inbox_delivery::sent_prompts_for_test(&prompt);
    assert_sent_without_the_fire(&team, message, fire, &prompt, &sent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_batch_sends_no_cancelled_fire_cases() {
    {
        eprintln!("case: a_cancelled_fire_leading_a_message_batch_is_cut_from_the_send");
        local_batch_sends_no_cancelled_fire("recurring-cut-lead", Cancelled::Lead).await;
    }
    {
        eprintln!("case: a_cancelled_fire_following_a_message_is_cut_from_the_send");
        local_batch_sends_no_cancelled_fire("recurring-cut-follower", Cancelled::Follower).await;
    }
}

/// Finding 2, leased child: the batch's relay waits for the leased agent's lane and the person
/// cancels the schedule meanwhile. The worker gets the message only.
async fn leased_batch_relays_no_cancelled_fire(label: &str, cancelled: Cancelled) {
    let team = team_with(label, None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;
    let mut worker = lease_child(&team, label).await;
    let lane = team
        .runtime
        .leased_agent_operations
        .lock(&worker.leased)
        .await;
    let (message, fire) = deliver_message_and_fire(&team, &wake, now, cancelled).await;
    let prompt = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox_event(message)
        .unwrap()
        .unwrap()
        .0
        .prompt_id
        .unwrap();
    wait_for_stage(&team, &prompt, "leased_agent_lane_wait_started").await;
    cancel_schedule(&team, &wake);
    drop(lane);
    let sent = worker
        .relayed_prompts(std::time::Duration::from_secs(3))
        .await;
    assert_sent_without_the_fire(&team, message, fire, &prompt, &sent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leased_batch_relays_no_cancelled_fire_cases() {
    {
        eprintln!("case: a_cancelled_fire_leading_a_leased_message_batch_is_cut_from_the_relay");
        leased_batch_relays_no_cancelled_fire("recurring-cut-relay-lead", Cancelled::Lead).await;
    }
    {
        eprintln!("case: a_cancelled_fire_following_a_leased_message_is_cut_from_the_relay");
        leased_batch_relays_no_cancelled_fire("recurring-cut-relay-follower", Cancelled::Follower)
            .await;
    }
}

/// Review of #1889 (round 9, design H): what a batch carries is derived from its rows, at
/// admission and again from the rows the send boundary leaves it.
///
/// The child's turn arms its recurring check-in and then waits on another timer, so its task is
/// Waiting when the schedule fires.
async fn arm_and_wait(team: &Team, now: u64) -> AgentWake {
    let store = &team.runtime.owned.durable_state_store;
    let wake = arm_recurring(team, now, "heartbeat");
    let mut later = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        "timer",
        "the release window".into(),
        now,
    );
    later.state = "scheduled".into();
    later.next_due_ms = Some(now + 3_600_000);
    team.runtime.arm_wake_source(&team.task, &later).unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: team.task.task_id.clone(),
            prompt: team.task.prompt_id.clone(),
            registrations: vec![later.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 3_600_000),
            reason: "Wait for the release window".into(),
            now,
        })
        .unwrap();
    end_child_turn(team).await;
    // The settlement's finish writes the wait's row; the rest of it is not needed here.
    team.runtime.owned.record_wait_started(&child_task(team));
    assert_eq!(
        child_task(team).state,
        ExecutionState::Waiting,
        "the child's task waits"
    );
    assert_eq!(
        wait_row(team)["status"],
        "running",
        "the task's wait shows as running"
    );
    wake
}

/// The row of the child task's wait in its transcript.
fn wait_row(team: &Team) -> serde_json::Value {
    let key = format!("wait:{}:", team.task.task_id);
    team.runtime
        .owned
        .latest_kernel_tool_row(&team.room, &team.child, &key)
        .expect("the task's wait has a row")
        .2
}

/// The cut gave the task its wait back: the row its batch's admission completed runs again,
/// and the wait's real end, here the person stopping the task, completes it with its own cause.
async fn assert_wait_row_runs_again_until_its_end(team: &Team) {
    let row = wait_row(team);
    assert_eq!(
        (&row["status"], &row["finished_at_ms"], row.get("woken_by")),
        (
            &serde_json::json!("running"),
            &serde_json::Value::Null,
            None
        ),
        "the wait row runs again: {row}"
    );
    let reopened = crate::session::unix_epoch_ms();
    let task = child_task(team);
    let Outcome::Task(cancelled) = team
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::CancelTask {
            task: task.task_id.clone(),
            owner: task.owner_user_id.clone(),
            revision: task.revision,
        })
        .unwrap()
    else {
        panic!("the cancelled task")
    };
    team.runtime
        .cancel_agent_task_resources(&cancelled)
        .await
        .unwrap();
    let row = wait_row(team);
    assert_eq!(
        (&row["status"], &row["woken_by"]["kind"]),
        (
            &serde_json::json!("completed"),
            &serde_json::json!("cancelled")
        ),
        "the wait's end completes the row with its own cause: {row}"
    );
    assert!(
        row["finished_at_ms"].as_u64().unwrap() >= reopened,
        "the row keeps the time of its real end: {row}"
    );
}

/// Finding 2 (r9 review of b532bcc596): admission completed the task's wait row; the cut that
/// gives the task its wait back runs the row again.
async fn local_cut_reopens_the_wait_row(label: &str, cancelled: Cancelled) {
    let team = team_with(label, None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_wait(&team, now).await;
    let lanes = &team.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&team.child_run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&team.child_run);
    let (message, fire) = deliver_message_and_fire(&team, &wake, now, cancelled).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .expect("the batch's dispatch waits for the provider lane");
    let prompt = message_prompt(&team, message);
    assert_fire_resumed_the_task(&team, &prompt);
    assert_eq!(
        wait_row(&team)["status"],
        "completed",
        "admission completed the wait row"
    );
    cancel_schedule(&team, &wake);
    drop(held);
    let sent = wait_for_local_send(&prompt).await;
    assert_sent_without_the_fire(&team, message, fire, &prompt, &sent);
    assert_task_kept_waiting(&team, &prompt);
    assert_wait_row_runs_again_until_its_end(&team).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_cut_reopens_the_wait_row_cases() {
    {
        eprintln!("case: a_cut_fire_that_led_the_batch_reopens_the_wait_row_it_closed");
        local_cut_reopens_the_wait_row("recurring-cut-row-lead", Cancelled::Lead).await;
    }
    {
        eprintln!("case: a_cut_fire_behind_a_message_reopens_the_wait_row_the_message_closed");
        local_cut_reopens_the_wait_row("recurring-cut-row-follower", Cancelled::Follower).await;
    }
}

/// Finding 2, a batch of the fire alone: the send boundary withdraws it and the task, which only
/// that fire woke, waits again; so does its wait row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawn_fire_reopens_the_wait_row_it_closed() {
    let team = team_with("recurring-withdrawn-row", None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_wait(&team, now).await;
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
    assert_fire_resumed_the_task(&team, fire.prompt_id.as_deref().unwrap());
    assert_eq!(
        wait_row(&team)["status"],
        "completed",
        "admission completed the wait row"
    );
    cancel_schedule(&team, &wake);
    drop(held);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while child_task(&team).state != ExecutionState::Waiting && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        child_task(&team).state,
        ExecutionState::Waiting,
        "the withdrawn fire gives the task its wait back: {:?}",
        inbox_summary(&team)
    );
    assert_wait_row_runs_again_until_its_end(&team).await;
}

/// Finding 2, leased child: the same cut at the relay's send boundary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_leased_fire_reopens_the_wait_row_it_closed() {
    let label = "recurring-cut-row-relay";
    let team = team_with(label, None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_wait(&team, now).await;
    let mut worker = lease_child(&team, label).await;
    let lane = team
        .runtime
        .leased_agent_operations
        .lock(&worker.leased)
        .await;
    let (message, fire) = deliver_message_and_fire(&team, &wake, now, Cancelled::Lead).await;
    let prompt = message_prompt(&team, message);
    wait_for_stage(&team, &prompt, "leased_agent_lane_wait_started").await;
    assert_eq!(
        wait_row(&team)["status"],
        "completed",
        "admission completed the wait row"
    );
    cancel_schedule(&team, &wake);
    drop(lane);
    let sent = worker
        .relayed_prompts(std::time::Duration::from_secs(3))
        .await;
    assert_sent_without_the_fire(&team, message, fire, &prompt, &sent);
    assert_task_kept_waiting(&team, &prompt);
    assert_wait_row_runs_again_until_its_end(&team).await;
}

/// The kernel committed the send boundary's cut and stopped before it wrote the transcript: the
/// wait row stays as admission completed it.
fn assert_cut_committed_without_its_row(team: &Team, cut: Outcome) {
    assert!(
        matches!(cut, Outcome::Cut),
        "the send boundary cut the fire out: {cut:?}"
    );
    assert_eq!(
        wait_row(team)["status"],
        "completed",
        "the stop lost the row's reopen"
    );
}

/// Finding 1 (r9 review of 2ac8b3987f), local child: the cut is committed and the kernel stops
/// before the transcript write. The dispatch waiting for the provider lane stands in for the
/// restarted kernel's redispatch: both reach the send boundary of the same prompt with the cut
/// already committed, and the row of the wait the cut gave back runs again.
async fn local_cut_stopped_before_its_row(label: &str, cancelled: Cancelled) {
    let team = team_with(label, None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_wait(&team, now).await;
    let lanes = &team.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&team.child_run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&team.child_run);
    let (message, _) = deliver_message_and_fire(&team, &wake, now, cancelled).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .expect("the batch's dispatch waits for the provider lane");
    let prompt = message_prompt(&team, message);
    cancel_schedule(&team, &wake);
    let lead = store
        .agent_event_for_prompt(&team.room, &team.child, &prompt)
        .unwrap()
        .unwrap();
    let cut = store
        .agent_lifecycle(Operation::BindSubmission {
            room: team.room.clone(),
            agent: team.child.clone(),
            sequence: lead.sequence,
            prompt: prompt.clone(),
            target: None,
            run: team.child_run.clone(),
            submit_epoch: 0,
            now: crate::session::unix_epoch_ms(),
            before_send: true,
        })
        .unwrap();
    assert_cut_committed_without_its_row(&team, cut);
    drop(held);
    wait_for_local_send(&prompt).await;
    assert_task_kept_waiting(&team, &prompt);
    assert_wait_row_runs_again_until_its_end(&team).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_cut_stopped_before_its_row_cases() {
    {
        eprintln!("case: a_cut_whose_row_a_stop_lost_reopens_the_row_at_the_next_send");
        local_cut_stopped_before_its_row("recurring-cut-stop-lead", Cancelled::Lead).await;
    }
    {
        eprintln!(
            "case: a_cut_behind_a_message_whose_row_a_stop_lost_reopens_the_row_at_the_next_send"
        );
        local_cut_stopped_before_its_row("recurring-cut-stop-follower", Cancelled::Follower).await;
    }
}

/// Finding 1, leased child: the relay's send boundary committed the cut and the kernel stopped
/// before the transcript write; the next relay of the prompt runs the row again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leased_cut_whose_row_a_stop_lost_reopens_the_row_at_the_next_relay() {
    let label = "recurring-cut-stop-relay";
    let team = team_with(label, None, false).await;
    let store = &team.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_wait(&team, now).await;
    let mut worker = lease_child(&team, label).await;
    let lane = team
        .runtime
        .leased_agent_operations
        .lock(&worker.leased)
        .await;
    let (message, _) = deliver_message_and_fire(&team, &wake, now, Cancelled::Lead).await;
    let prompt = message_prompt(&team, message);
    wait_for_stage(&team, &prompt, "leased_agent_lane_wait_started").await;
    cancel_schedule(&team, &wake);
    let lead = store
        .agent_event_for_prompt(&team.room, &team.child, &prompt)
        .unwrap()
        .unwrap();
    let cut = store
        .agent_lifecycle(Operation::WithdrawRetiredSend {
            room: team.room.clone(),
            agent: team.child.clone(),
            sequence: lead.sequence,
            prompt: prompt.clone(),
        })
        .unwrap();
    assert_cut_committed_without_its_row(&team, cut);
    drop(lane);
    worker
        .relayed_prompts(std::time::Duration::from_secs(3))
        .await;
    assert_task_kept_waiting(&team, &prompt);
    assert_wait_row_runs_again_until_its_end(&team).await;
}

fn child_task(team: &Team) -> AgentTaskExecution {
    team.runtime
        .owned
        .durable_state_store
        .agent_task(&team.task.task_id)
        .unwrap()
        .unwrap()
}

fn message_prompt(team: &Team, message: u64) -> String {
    team.runtime
        .owned
        .durable_state_store
        .agent_inbox_event(message)
        .unwrap()
        .unwrap()
        .0
        .prompt_id
        .unwrap()
}

/// The fire resumed the Waiting task when its batch was admitted.
fn assert_fire_resumed_the_task(team: &Team, prompt: &str) {
    let task = child_task(team);
    assert!(
        task.state == ExecutionState::Working
            && (task.prompt_id == prompt || task.pending_prompt_id.as_deref() == Some(prompt)),
        "the fire's batch resumed the waiting task: {task:?}"
    );
}

/// The cut took the only row that woke the task out of the batch: the task waits again with its
/// wait, and the message runs as an ordinary turn of its own, no continuation of that task.
fn assert_task_kept_waiting(team: &Team, prompt: &str) {
    let task = child_task(team);
    assert_eq!(
        (&task.state, task.pending_prompt_id.as_deref()),
        (&ExecutionState::Waiting, None),
        "the task the cut fire woke waits again: {task:?}"
    );
    assert!(task.wait.is_some(), "the task keeps its wait: {task:?}");
    assert_ne!(
        task.prompt_id, prompt,
        "the message's turn is not the task's: {task:?}"
    );
    let turn = team
        .runtime
        .owned
        .durable_state_store
        .agent_turn_task(&team.room, &team.child, prompt)
        .unwrap();
    assert!(
        turn.as_ref()
            .is_none_or(|t| t.task_id == prompt && t.state == ExecutionState::Working),
        "the message runs as an ordinary turn of its own: {turn:?}"
    );
}

/// Finding 1, local child: a recurring fire admitted while its task waits, with a message in the
/// same batch; the person cancels the schedule while the batch waits for the provider lane.
async fn local_cut_keeps_the_task_waiting(label: &str, cancelled: Cancelled) {
    let team = team_with(label, None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_wait(&team, now).await;
    let lanes = &team.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&team.child_run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&team.child_run);
    let (message, fire) = deliver_message_and_fire(&team, &wake, now, cancelled).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .expect("the batch's dispatch waits for the provider lane");
    let prompt = message_prompt(&team, message);
    assert_fire_resumed_the_task(&team, &prompt);
    cancel_schedule(&team, &wake);
    drop(held);
    let sent = wait_for_local_send(&prompt).await;
    assert_sent_without_the_fire(&team, message, fire, &prompt, &sent);
    assert_task_kept_waiting(&team, &prompt);
}

/// The texts the local send boundary let through for `prompt`, once the dispatch settled.
async fn wait_for_local_send(prompt: &str) -> Vec<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while crate::runtime::state::agent_inbox_delivery::sent_prompts_for_test(prompt).is_empty()
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    crate::runtime::state::agent_inbox_delivery::sent_prompts_for_test(prompt)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_cut_keeps_the_task_waiting_cases() {
    {
        eprintln!("case: a_cut_fire_that_woke_a_waiting_task_leaves_it_waiting");
        local_cut_keeps_the_task_waiting("recurring-cut-waiting-lead", Cancelled::Lead).await;
    }
    {
        eprintln!("case: a_cut_follower_fire_that_woke_a_waiting_task_leaves_it_waiting");
        local_cut_keeps_the_task_waiting("recurring-cut-waiting-follower", Cancelled::Follower)
            .await;
    }
}

/// Finding 1, leased child: the same batch waits for the leased agent's lane.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_leased_fire_that_woke_a_waiting_task_leaves_it_waiting() {
    let label = "recurring-cut-relay-waiting";
    let team = team_with(label, None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_wait(&team, now).await;
    let mut worker = lease_child(&team, label).await;
    let lane = team
        .runtime
        .leased_agent_operations
        .lock(&worker.leased)
        .await;
    let (message, fire) = deliver_message_and_fire(&team, &wake, now, Cancelled::Lead).await;
    let prompt = message_prompt(&team, message);
    wait_for_stage(&team, &prompt, "leased_agent_lane_wait_started").await;
    assert_fire_resumed_the_task(&team, &prompt);
    cancel_schedule(&team, &wake);
    drop(lane);
    let sent = worker
        .relayed_prompts(std::time::Duration::from_secs(3))
        .await;
    assert_sent_without_the_fire(&team, message, fire, &prompt, &sent);
    assert_task_kept_waiting(&team, &prompt);
}

/// Long enough that the fire and two such messages cross the wake's inline budget while the
/// two messages alone fit in it.
fn long_text(marker: &str, len: usize) -> String {
    let mut text = format!("{marker}: ");
    while text.len() < len {
        text.push_str("the build log line repeats. ");
    }
    text.truncate(len);
    text
}

/// A fire with a long label leads two long queued messages in one prompt. The second message
/// does not fit the prompt's inline budget behind the fire: it is only counted in the summary.
/// Returns the two messages' sequences.
async fn deliver_fire_and_long_messages(team: &Team, wake: &AgentWake, now: u64) -> (u64, u64) {
    let store = &team.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
        .unwrap();
    let message = |marker: &str| {
        let message = crate::durable_state::agent_lifecycle::occurrence(
            &team.room,
            &team.child,
            "peer",
            marker,
            "message",
            serde_json::json!({"message": long_text(marker, 8_200)}),
        );
        let Outcome::Event(message) = store.agent_lifecycle(Operation::Occur(message)).unwrap()
        else {
            panic!("the message was not recorded")
        };
        message.sequence
    };
    let (first, second) = (message("first-long-note"), message("second-long-note"));
    Box::pin(team.runtime.deliver_agent_inbox(&team.room, &team.child))
        .await
        .unwrap();
    let rows = store.agent_inbox(&team.room, &team.child, 0).unwrap();
    let fire = rows
        .iter()
        .find(|e| e.source_id == wake.id)
        .expect("the timer fired");
    let prompt_of = |sequence| {
        rows.iter()
            .find(|e| e.sequence == sequence)
            .and_then(|e| e.prompt_id.clone())
    };
    assert!(
        fire.prompt_id.is_some()
            && prompt_of(first) == fire.prompt_id
            && prompt_of(second) == fire.prompt_id,
        "the fire and both messages wake the child as one prompt: {:?}",
        inbox_summary(team)
    );
    let shown = |sequence| store.agent_inbox_event(sequence).unwrap().unwrap().1;
    assert!(
        shown(first) && !shown(second),
        "behind the fire only the first message fits the inline budget: first {} second {}",
        shown(first),
        shown(second)
    );
    (first, second)
}

/// After the cut the rebuilt prompt quotes the second message too: it counts as shown, so the
/// send's receipt settles it like the first one.
fn assert_rebuilt_prompt_shows_both(team: &Team, first: u64, second: u64, sent: &[String]) {
    assert_eq!(sent.len(), 1, "the batch is sent once: {sent:?}");
    assert!(
        sent[0].contains("> first-long-note") && sent[0].contains("> second-long-note"),
        "the rebuilt prompt quotes both messages: {sent:?}"
    );
    assert!(
        !sent[0].contains("long-label-check-in"),
        "the rebuilt prompt carries no cancelled fire: {sent:?}"
    );
    let shown = |sequence| {
        team.runtime
            .owned
            .durable_state_store
            .agent_inbox_event(sequence)
            .unwrap()
            .unwrap()
            .1
    };
    assert!(
        shown(first) && shown(second),
        "both quoted messages count as shown: first {} second {}",
        shown(first),
        shown(second)
    );
}

/// Finding 2, local child: the cut frees the inline budget the fire used; the receipt of the
/// rebuilt prompt settles the message it now quotes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_the_cut_lets_into_the_prompt_is_settled_by_its_receipt() {
    let team = team_with("recurring-cut-shown", None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_recurring(&team, now, &long_text("long-label-check-in", 1_650));
    end_child_turn(&team).await;
    let lanes = &team.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&team.child_run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&team.child_run);
    let (first, second) = deliver_fire_and_long_messages(&team, &wake, now).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .expect("the batch's dispatch waits for the provider lane");
    let prompt = message_prompt(&team, first);
    cancel_schedule(&team, &wake);
    drop(held);
    let sent = wait_for_local_send(&prompt).await;
    assert_rebuilt_prompt_shows_both(&team, first, second, &sent);
    let store = &team.runtime.owned.durable_state_store;
    let state = |sequence| store.agent_inbox_event(sequence).unwrap().unwrap().0.state;
    assert_eq!(
        (state(first), state(second)),
        ("acknowledged".to_string(), "acknowledged".to_string()),
        "the send's receipt settles both quoted messages: {:?}",
        inbox_summary(&team)
    );
}

/// Finding 2, leased child: the relayed rebuilt prompt's rows count as shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_the_cut_lets_into_a_leased_prompt_counts_as_shown() {
    let label = "recurring-cut-relay-shown";
    let team = team_with(label, None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_recurring(&team, now, &long_text("long-label-check-in", 1_650));
    end_child_turn(&team).await;
    let mut worker = lease_child(&team, label).await;
    let lane = team
        .runtime
        .leased_agent_operations
        .lock(&worker.leased)
        .await;
    let (first, second) = deliver_fire_and_long_messages(&team, &wake, now).await;
    let prompt = message_prompt(&team, first);
    wait_for_stage(&team, &prompt, "leased_agent_lane_wait_started").await;
    cancel_schedule(&team, &wake);
    drop(lane);
    let sent = worker
        .relayed_prompts(std::time::Duration::from_secs(3))
        .await;
    assert_rebuilt_prompt_shows_both(&team, first, second, &sent);
}

/// Finding 3: the terminal shows only the input the provider was sent, the rebuilt prompt,
/// never the unsent original that still carried the cancelled fire.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_terminal_records_only_the_rebuilt_prompt_it_sent() {
    let team = team_with("recurring-cut-terminal", None, false).await;
    let now = crate::session::unix_epoch_ms();
    let wake = arm_and_end_turn(&team, now, &[]).await;
    let lanes = &team.runtime.provider_runtime_lanes;
    let held = lanes.acquire(&team.child_run).await;
    let waiting = lanes.notify_on_next_acquire_for_tests(&team.child_run);
    let (message, fire) = deliver_message_and_fire(&team, &wake, now, Cancelled::Lead).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified())
        .await
        .expect("the batch's dispatch waits for the provider lane");
    let prompt = message_prompt(&team, message);
    cancel_schedule(&team, &wake);
    drop(held);
    let sent = wait_for_local_send(&prompt).await;
    assert_sent_without_the_fire(&team, message, fire, &prompt, &sent);
    let inputs: Vec<String> = team
        .runtime
        .owned
        .terminal_stream
        .input_records()
        .into_iter()
        .filter(|record| record.session_id == team.room)
        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
        .filter(|input| input.contains("please also check the build"))
        .collect();
    assert_eq!(
        inputs.len(),
        1,
        "the terminal records the sent prompt once: {inputs:?}"
    );
    assert!(
        !inputs[0].contains(&format!("Event {fire} (")) && !inputs[0].contains("heartbeat"),
        "the terminal input carries no cancelled fire: {inputs:?}"
    );
}
