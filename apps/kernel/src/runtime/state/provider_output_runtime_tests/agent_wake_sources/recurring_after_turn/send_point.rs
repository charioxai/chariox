//! Review of #1889 (round 9): a timer's cancel is decided at the last point before the send,
//! after every wait, also the relay's wait for its state.
use super::super::super::child_finished::Team;
use super::*;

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
        let mut relay = team.runtime.owned.relay_state.write().await;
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
    let relay_state = team.runtime.owned.relay_state.write().await;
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
