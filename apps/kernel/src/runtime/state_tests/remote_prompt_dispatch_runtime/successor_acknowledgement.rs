// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A successor started right after a leased turn's ending is dispatched like any other queued
//! prompt: the turn it starts is followed, a refusal ends it, a lost answer is asked for again.
//! Review P2s (#1850, #1869 r9): it is acknowledged like any other dispatch, its delivery and the agent state it leaves in one
//! commit under the ending's ownership locks. An owner update or the successor's own failure
//! lands wholly before or wholly after it, alike in memory and after a restart.
use super::lost_worker_run::{
    delivered_fixture, follow_in_place_of_home, lose_the_accepted_turn,
    lose_the_accepted_turn_answering_after, submitted, submitted_home_prompt,
};
use super::*;
use std::time::Duration;

const LOST_RUN: &str = "worker-run-lost";
const SUCCESSOR_RUN: &str = "worker-run-successor";

/// How long one side of a race waits for the other. An acknowledgement that does not hold
/// the agent for its whole commit lets the other side finish well within it.
const RACE_WINDOW: Duration = Duration::from_secs(1);

type HideThread = std::thread::JoinHandle<Result<crate::agent::AgentInstance, DaemonError>>;

fn hide_request(
    fixture: &ReceiptReconciliationFixture,
) -> (crate::local::HideAgentRequest, String) {
    let owner = fixture
        .runtime
        .owned
        .session_store
        .get_session(&fixture.session_id)
        .expect("home session should exist")
        .owner_user_id()
        .to_string();
    (
        crate::local::HideAgentRequest {
            session_id: fixture.session_id.clone(),
            agent_id: fixture.agent_id.clone(),
            hidden: true,
        },
        owner,
    )
}

async fn wait_for_successor_delivered(fixture: &ReceiptReconciliationFixture) {
    let owned = &fixture.runtime.owned;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        if owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &fixture.agent_id)
            .is_some_and(|prompt| {
                prompt.id() == fixture.successor_prompt_id
                    && prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            })
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the successor should be delivered"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn restarted_agent(fixture: ReceiptReconciliationFixture) -> crate::agent::AgentInstance {
    let config = fixture.app.lock().await.config().clone();
    let agent_id = fixture.agent_id.clone();
    drop(fixture);
    // A slow build host takes well over ten seconds to open a restarted home's stores.
    let restarted = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match crate::test_support::bootstrap_authenticated_app(config.clone()) {
                Ok(app) => return app,
                Err(DaemonError::LocalTransport {
                    operation: "durable_state.acquire_owner",
                    ..
                }) => tokio::time::sleep(Duration::from_millis(10)).await,
                Err(error) => panic!("the home should restart: {error}"),
            }
        }
    })
    .await
    .expect("the stopped home's owners should exit");
    restarted
        .agents()
        .get_agent(&agent_id)
        .expect("the home agent is restored")
}

fn bound_run(agent: &crate::agent::AgentInstance) -> Option<&str> {
    agent
        .remote_execution()
        .and_then(|binding| binding.active_worker_provider_run_id.as_deref())
}

// The reviewer's interleaving on #1850: the owner hides the agent right after the
// acknowledgement wrote the successor's delivery with Idle, before memory left Error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_owner_hide_right_after_a_successor_acknowledgement_keeps_its_successor_out_of_error() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = delivered_fixture(&relay_url, "successor-ack-hide-after", LOST_RUN).await;
    let _following = follow_in_place_of_home(&fixture);
    let (request, owner) = hide_request(&fixture);
    let runtime = fixture.runtime.clone();
    let hide_slot = Arc::new(std::sync::Mutex::new(None::<HideThread>));
    let slot = Arc::clone(&hide_slot);
    crate::durable_prompt_state::idle_commit_hook::after_next(&fixture.agent_id, move || {
        let (done, finished) = std::sync::mpsc::channel();
        let hide = std::thread::spawn(move || {
            let hidden = runtime.hide_agent_in_session(&request, &owner);
            let _ = done.send(());
            hidden
        });
        let _ = finished.recv_timeout(RACE_WINDOW);
        *slot.lock().unwrap() = Some(hide);
    });

    lose_the_accepted_turn(listener, &fixture, LOST_RUN).await;
    wait_for_successor_delivered(&fixture).await;
    let hide = hide_slot
        .lock()
        .unwrap()
        .take()
        .expect("the acknowledgement takes the agent out of the lost turn's Error");
    tokio::task::spawn_blocking(move || hide.join().expect("hide thread"))
        .await
        .unwrap()
        .expect("the owner hides the agent");

    let live = fixture
        .runtime
        .owned
        .agent_store
        .get_agent(&fixture.agent_id)
        .unwrap();
    assert!(live.hidden(), "the hide holds");
    assert_ne!(live.state(), crate::agent::AgentState::Error);
    let restarted = restarted_agent(fixture).await;
    assert!(restarted.hidden(), "the hide is durable");
    assert_ne!(
        restarted.state(),
        crate::agent::AgentState::Error,
        "the hide never writes the lost turn's Error over its delivered successor"
    );
    assert_eq!(bound_run(&restarted), Some(SUCCESSOR_RUN));
}

// #1850: an owner hide changed the agent while the lost turn's Error still held, and writes
// the agent durably only after the acknowledgement would have.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_owner_hide_begun_before_a_successor_acknowledgement_never_writes_back_its_old_error() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = delivered_fixture(&relay_url, "successor-ack-hide-before", LOST_RUN).await;
    let _following = follow_in_place_of_home(&fixture);
    let (request, owner) = hide_request(&fixture);
    let runtime = fixture.runtime.clone();
    let submitted = Arc::new(tokio::sync::Notify::new());
    let answer = Arc::new(tokio::sync::Notify::new());
    let (acknowledged, acknowledgement_seen) = std::sync::mpsc::channel();
    crate::durable_prompt_state::idle_commit_hook::after_next(&fixture.agent_id, move || {
        let _ = acknowledged.send(());
    });
    let answer_successor = Arc::clone(&answer);
    crate::agent::agent_write_hook::before_next_write(&fixture.agent_id, move || {
        answer_successor.notify_one();
        let _ = acknowledgement_seen.recv_timeout(RACE_WINDOW);
    });
    let successor_sent = Arc::clone(&submitted);
    let hide = tokio::spawn(async move {
        successor_sent.notified().await;
        tokio::task::spawn_blocking(move || runtime.hide_agent_in_session(&request, &owner))
            .await
            .unwrap()
    });

    assert!(lose_the_accepted_turn_answering_after(
        listener,
        &fixture,
        LOST_RUN,
        Some((submitted, answer))
    )
    .await
    .expect("the drain reports the lost lease"));
    hide.await.unwrap().expect("the owner hides the agent");
    wait_for_successor_delivered(&fixture).await;

    let live = fixture
        .runtime
        .owned
        .agent_store
        .get_agent(&fixture.agent_id)
        .unwrap();
    assert!(live.hidden(), "the hide holds");
    assert_ne!(live.state(), crate::agent::AgentState::Error);
    assert_eq!(bound_run(&live), Some(SUCCESSOR_RUN));
    let restarted = restarted_agent(fixture).await;
    assert!(restarted.hidden(), "the hide is durable");
    assert_ne!(
        restarted.state(),
        crate::agent::AgentState::Error,
        "the hide's durable write carries the acknowledged state, not the lost turn's Error"
    );
    assert_eq!(
        bound_run(&restarted),
        Some(SUCCESSOR_RUN),
        "the hide's durable write keeps the successor bound"
    );
}

// The reviewer's interleaving on #1869: the successor's own failed ending commits right
// after its acknowledgement wrote the delivery with Idle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successor_failing_during_its_acknowledgement_keeps_its_own_error() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = delivered_fixture(&relay_url, "successor-ack-fails", LOST_RUN).await;
    let mut binding = fixture
        .runtime
        .owned
        .agent_store
        .get_agent(&fixture.agent_id)
        .unwrap()
        .remote_execution()
        .cloned()
        .expect("agent is leased");
    binding.active_worker_provider_run_id = Some(SUCCESSOR_RUN.to_string());
    let runtime = fixture.runtime.clone();
    let handle = tokio::runtime::Handle::current();
    let session_id = fixture.session_id.clone();
    let agent_id = fixture.agent_id.clone();
    let successor = fixture.successor_prompt_id.clone();
    let ending_slot = Arc::new(std::sync::Mutex::new(None));
    let slot = Arc::clone(&ending_slot);
    crate::durable_prompt_state::idle_commit_hook::after_next(&fixture.agent_id, move || {
        let (done, finished) = std::sync::mpsc::channel();
        let ending = std::thread::spawn(move || {
            let ended = handle
                .block_on(runtime.settle_remote_prompt_receipt(
                    &session_id,
                    &agent_id,
                    crate::runtime::state::remote_prompt_lifecycle_runtime::RemotePromptReceipt {
                        prompt_id: &successor,
                        binding: &binding,
                        provider_run_id: SUCCESSOR_RUN,
                        termination: None,
                        diagnostic: Some("the successor's provider failed".to_string()),
                    },
                    None,
                ))
                .map(|_| ());
            let _ = done.send(());
            ended
        });
        let _ = finished.recv_timeout(RACE_WINDOW);
        *slot.lock().unwrap() = Some(ending);
    });

    lose_the_accepted_turn(listener, &fixture, LOST_RUN).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let ending = loop {
        if let Some(ending) = ending_slot.lock().unwrap().take() {
            break ending;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the acknowledgement takes the agent out of the lost turn's Error"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    tokio::task::spawn_blocking(move || ending.join().expect("ending thread"))
        .await
        .unwrap()
        .expect("the successor's failed ending settles");

    let owned = &fixture.runtime.owned;
    let session = owned
        .session_store
        .get_session(&fixture.session_id)
        .unwrap();
    assert!(
        owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &fixture.agent_id)
            .is_none(),
        "the failed successor ended"
    );
    assert_eq!(
        owned
            .agent_store
            .get_agent(&fixture.agent_id)
            .unwrap()
            .state(),
        crate::agent::AgentState::Error,
        "the acknowledgement never clears the successor's own Error"
    );
    let restarted = restarted_agent(fixture).await;
    assert_eq!(restarted.state(), crate::agent::AgentState::Error);
}

/// Fails every write that records the successor's worker run on `fixture`'s agent, until the
/// trigger is dropped.
fn fail_successor_run_binding(fixture: &ReceiptReconciliationFixture) -> rusqlite::Connection {
    let fault = rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
        .expect("durable store should open");
    let agent_id = &fixture.agent_id;
    fault
        .execute_batch(&format!(
            "CREATE TRIGGER fail_successor_run_binding BEFORE INSERT ON durable_state_events
             WHEN (NEW.kind = 'agent.updated'
                   AND json_extract(NEW.payload_json, '$.agent.id') = '{agent_id}'
                   AND json_extract(NEW.payload_json,
                       '$.agent.remote_execution.active_worker_provider_run_id') = '{SUCCESSOR_RUN}')
               OR (NEW.kind = '{kind}'
                   AND json_extract(NEW.payload_json, '$.agent_id') = '{agent_id}'
                   AND json_extract(NEW.payload_json, '$.worker_run.bound') = '{SUCCESSOR_RUN}')
             BEGIN SELECT RAISE(FAIL, 'injected successor run binding failure'); END;",
            kind = crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND,
        ))
        .expect("fault trigger should install");
    fault
}

fn is_delivered(prompt: Option<&crate::session::PromptQueueItem>, prompt_id: &str) -> bool {
    prompt.is_some_and(|prompt| {
        prompt.id() == prompt_id
            && prompt.durable_delivery_phase()
                == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
    })
}

/// The successor as the journal last recorded it.
fn journaled_active_prompt(
    fixture: &ReceiptReconciliationFixture,
) -> Option<crate::session::PromptQueueItem> {
    fixture
        .runtime
        .owned
        .durable_state_store
        .load_events_by_kind(crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND)
        .expect("prompt-state events should load")
        .into_iter()
        .rev()
        .map(|event| {
            crate::durable_prompt_state::DurablePromptStateEventPayload::decode(
                &event.payload.to_string(),
            )
            .expect("prompt-state event should decode")
        })
        .find(|state| state.agent_id == fixture.agent_id)
        .and_then(|state| state.active_prompt)
}

/// The worker of `fixture` behind its relay, answering one request at a time.
struct FakeWorker {
    listener: TcpListener,
    id: String,
    machine_id: String,
    public_key: String,
    private_key: String,
    home_public_key: String,
    leased_agent_id: String,
    execution_lease_id: String,
    successor_prompt_id: String,
}

impl FakeWorker {
    fn new(listener: TcpListener, fixture: &ReceiptReconciliationFixture) -> Self {
        let agent = fixture
            .runtime
            .owned
            .agent_store
            .get_agent(&fixture.agent_id)
            .unwrap();
        let binding = agent.remote_execution().expect("agent is leased");
        Self {
            listener,
            id: fixture.worker_id.clone(),
            machine_id: fixture.worker_machine_id.clone(),
            public_key: fixture.worker_public_key.clone(),
            private_key: fixture.worker_private_key.clone(),
            home_public_key: fixture.home_public_key.clone(),
            leased_agent_id: fixture.leased_agent_id.clone(),
            execution_lease_id: binding.execution_lease_id.clone(),
            successor_prompt_id: fixture.successor_prompt_id.clone(),
        }
    }

    async fn next(&self) -> FakeRelayPeerRequest {
        receive_fake_worker_peer_request(
            &self.listener,
            &self.id,
            &self.machine_id,
            &self.public_key,
            &self.private_key,
            None,
        )
        .await
    }

    async fn answer(&self, request: FakeRelayPeerRequest, response: RelayPeerResponse) {
        send_fake_worker_peer_response(
            request,
            &self.id,
            &self.private_key,
            &self.home_public_key,
            response,
        )
        .await;
    }

    async fn refuse(&self, request: FakeRelayPeerRequest, code: &str) {
        send_fake_worker_peer_error(request, &self.id, code, "refused by the fake worker").await;
    }

    /// The restarted worker no longer knows the accepted turn; returns home's next request,
    /// its queued successor.
    async fn lose_the_accepted_turn(&self) -> FakeRelayPeerRequest {
        let drain = self.next().await;
        assert!(matches!(
            &drain.request,
            RelayPeerRequest::DrainLeasedRuntimeProjection { provider_run_id, .. }
                if provider_run_id == LOST_RUN
        ));
        self.refuse(drain, "leased_agent_not_found").await;
        answer_lost_turn_inventory(&self.listener).await;
        let successor = self.next().await;
        assert_eq!(
            submitted_home_prompt(&successor.request).map(|(_, prompt)| prompt),
            Some(self.successor_prompt_id.as_str()),
        );
        successor
    }

    async fn accept_successor(&self, request: FakeRelayPeerRequest) {
        let accepted = submitted(
            &self.successor_prompt_id,
            &self.leased_agent_id,
            SUCCESSOR_RUN,
        );
        self.answer(request, accepted).await;
    }

    async fn answer_successor_receipt(&self, request: FakeRelayPeerRequest) {
        assert!(is_successor_receipt_query(
            &request.request,
            &self.successor_prompt_id
        ));
        let receipt = RelayPeerResponse::LeasedPromptReceiptQueried {
            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                home_prompt_id: self.successor_prompt_id.clone(),
                worker_provider_run_id: SUCCESSOR_RUN.to_string(),
                phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                target_home_prompt_id: None,
                execution_lease_id: Some(self.execution_lease_id.clone()),
            }),
        };
        self.answer(request, receipt).await;
    }
}

fn is_successor_receipt_query(request: &RelayPeerRequest, prompt_id: &str) -> bool {
    matches!(
        request,
        RelayPeerRequest::ReconcileLeasedPromptReceipt { home_prompt_id, .. }
            if home_prompt_id == prompt_id
    )
}

fn is_successor_drain(request: &RelayPeerRequest) -> bool {
    matches!(
        request,
        RelayPeerRequest::DrainLeasedRuntimeProjection { provider_run_id, .. }
            if provider_run_id == SUCCESSOR_RUN
    )
}

/// Loses the fixture's accepted turn while `worker` plays its part, and returns what it saw.
async fn lose_the_turn_while<T: Send + 'static>(
    fixture: &ReceiptReconciliationFixture,
    worker: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    let worker = tokio::spawn(worker);
    let _ = fixture
        .runtime
        .drain_remote_prompt_projection_once(&fixture.session_id, &fixture.agent_id)
        .await;
    tokio::time::timeout(Duration::from_secs(30), worker)
        .await
        .expect("the fake worker should finish its part")
        .expect("fake worker assertions should hold")
}

// Row 1771: the worker restarts and loses an accepted turn; the next message runs there and
// ends, but nobody asks for its result, so the agent shows running for ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_successor_of_a_lost_turn_is_followed_until_it_ends() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = delivered_fixture(&relay_url, "successor-followed", LOST_RUN).await;
    let worker = FakeWorker::new(listener, &fixture);
    let followed = lose_the_turn_while(&fixture, async move {
        let successor = worker.lose_the_accepted_turn().await;
        worker.accept_successor(successor).await;
        worker.next().await.request
    })
    .await;
    assert!(
        is_successor_drain(&followed),
        "home follows the turn it started: {followed:?}"
    );
}

// Row 1771: a successor the worker refuses stayed active for ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_successor_of_a_lost_turn_ends_with_its_reason() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = delivered_fixture(&relay_url, "successor-refused", LOST_RUN).await;
    let worker = FakeWorker::new(listener, &fixture);
    lose_the_turn_while(&fixture, async move {
        let successor = worker.lose_the_accepted_turn().await;
        worker
            .refuse(
                successor,
                crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_UNUSABLE_CODE,
            )
            .await;
    })
    .await;

    let owned = &fixture.runtime.owned;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let active = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &fixture.agent_id);
        let told = owned
            .operational_history_store
            .load_session_history_entries(&fixture.session_id, Some(&fixture.agent_id))
            .unwrap()
            .iter()
            .any(|entry| {
                entry.text.contains(
                    "The selected provider account is unavailable for use on worker kernel",
                )
            });
        if active.is_none() && told {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the refused successor ends and says why; active={:?} told={told}",
            active.map(|prompt| prompt.id().to_string())
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// Row 1771: the connection breaks after the successor was sent. Home asks the worker again
// until it knows, and never sends it a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successor_whose_answer_was_lost_is_asked_for_until_the_worker_answers() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = delivered_fixture(&relay_url, "successor-answer-lost", LOST_RUN).await;
    let worker = FakeWorker::new(listener, &fixture);
    let successor = fixture.successor_prompt_id.clone();
    let followed = lose_the_turn_while(&fixture, async move {
        drop(worker.lose_the_accepted_turn().await);
        let asked = worker.next().await;
        assert!(is_successor_receipt_query(&asked.request, &successor));
        drop(asked);
        let asked_again = worker.next().await;
        worker.answer_successor_receipt(asked_again).await;
        worker.next().await.request
    })
    .await;
    assert!(is_successor_drain(&followed), "{followed:?}");
    wait_for_successor_delivered(&fixture).await;
}

// Row 923: a Room deleted while a prompt's delivery is uncertain ends the questions about it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_room_ends_the_questions_about_its_uncertain_prompt() {
    let fixture = make_receipt_reconciliation_fixture("ws://127.0.0.1:9", "deleted-room").await;
    let owned = &fixture.runtime.owned;
    owned
        .session_store
        .delete_session(&fixture.session_id)
        .expect("the Room is deleted");
    fixture
        .runtime
        .spawn_remote_prompt_receipt_reconciliation(fixture.dispatch.clone());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !owned.remote_prompt_recoveries.lock().unwrap().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "nothing is left to ask about in a deleted Room"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// Review P1 (#1850/#1869 r9): the worker accepted the successor, but the acknowledgement's
// write fails. Nothing of it may hold anywhere (owner, session, journal, binding), and once
// the write succeeds again the same accepted run is acknowledged from the worker's receipt,
// without a restart or a second submission.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_successor_acknowledgement_whose_write_fails_binds_its_accepted_run_on_retry() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = delivered_fixture(&relay_url, "successor-ack-write-fails", LOST_RUN).await;
    let _following = follow_in_place_of_home(&fixture);
    let fault = fail_successor_run_binding(&fixture);

    let worker = FakeWorker::new(listener, &fixture);
    let receipts = lose_the_turn_while(&fixture, async move {
        let successor = worker.lose_the_accepted_turn().await;
        worker.accept_successor(successor).await;
        tokio::spawn(async move {
            loop {
                let request = worker.next().await;
                worker.answer_successor_receipt(request).await;
            }
        })
        .abort_handle()
    })
    .await;

    // Through a whole window of failing writes nothing of the acknowledgement may hold.
    let owned = &fixture.runtime.owned;
    let successor = fixture.successor_prompt_id.as_str();
    let window = tokio::time::Instant::now() + 2 * RACE_WINDOW;
    while tokio::time::Instant::now() < window {
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert!(
            !is_delivered(
                owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &fixture.agent_id)
                    .as_ref(),
                successor
            ),
            "the owner never holds an acknowledgement whose write failed"
        );
        assert!(
            !is_delivered(
                session.active_prompt_for_agent(&fixture.agent_id),
                successor
            ),
            "the session never shows an acknowledgement whose write failed"
        );
        assert!(
            !is_delivered(journaled_active_prompt(&fixture).as_ref(), successor),
            "the journal never holds half of a failed acknowledgement"
        );
        assert_ne!(
            bound_run(&owned.agent_store.get_agent(&fixture.agent_id).unwrap()),
            Some(SUCCESSOR_RUN)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    fault
        .execute_batch("DROP TRIGGER fail_successor_run_binding;")
        .expect("fault trigger should drop");
    wait_for_successor_delivered(&fixture).await;
    receipts.abort();
    let live = owned.agent_store.get_agent(&fixture.agent_id).unwrap();
    assert_eq!(
        bound_run(&live),
        Some(SUCCESSOR_RUN),
        "the retry binds the run"
    );
    assert_ne!(live.state(), crate::agent::AgentState::Error);
    let restarted = restarted_agent(fixture).await;
    assert_eq!(bound_run(&restarted), Some(SUCCESSOR_RUN));
    assert_ne!(restarted.state(), crate::agent::AgentState::Error);
}

type OwnerUpdate = Box<
    dyn FnOnce(
            KernelRuntimeState,
            String,
            String,
            String,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<(), DaemonError>> + Send>,
        > + Send,
>;

/// The fake worker takes the leased agent's config update.
async fn answer_config_update(listener: TcpListener, fixture: &ReceiptReconciliationFixture) {
    let config = receive_fake_worker_peer_request(
        &listener,
        &fixture.worker_id,
        &fixture.worker_machine_id,
        &fixture.worker_public_key,
        &fixture.worker_private_key,
        None,
    )
    .await;
    let RelayPeerRequest::UpdateLeasedAgentConfig {
        leased_agent_id,
        execution_mode,
        permission_level,
    } = config.request.clone()
    else {
        panic!("the worker expects a config update: {:?}", config.request);
    };
    let leased_agent = crate::execution_lease::LeasedAgent {
        id: leased_agent_id,
        lease_id: "lease-1".to_string(),
        home_agent_id: fixture.agent_id.clone(),
        provider: "dev-stub".to_string(),
        account_profile: "default".to_string(),
        model: None,
        effort: None,
        service_tier: None,
        execution_mode: Some(execution_mode),
        permission_level: Some(permission_level),
        backing_session_id: "worker-session-1".to_string(),
        backing_agent_id: "worker-agent-1".to_string(),
        backing_attachment_id: "worker-attachment-1".to_string(),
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
        created_at_ms: 1,
    };
    send_fake_worker_peer_response(
        config,
        &fixture.worker_id,
        &fixture.worker_private_key,
        &fixture.home_public_key,
        RelayPeerResponse::LeasedAgentConfigUpdated { leased_agent },
    )
    .await;
}

/// An owner update reads the whole agent while a failed turn's Error holds, the worker's
/// acknowledgement of the next turn commits, then the update writes what it read. Returns the
/// restarted agent.
async fn owner_update_written_over_an_acknowledgement(
    suffix: &str,
    answers_config: bool,
    update: OwnerUpdate,
) -> crate::agent::AgentInstance {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = make_receipt_reconciliation_fixture(&relay_url, suffix).await;
    let owned = &fixture.runtime.owned;
    // The lease's binding is durable before any turn on it, as a lease records it.
    fixture
        .runtime
        .record_agent_durable_event(
            "agent.updated",
            &owned.agent_store.get_agent(&fixture.agent_id).unwrap(),
            None,
        )
        .expect("the leased agent is recorded");
    owned
        .agent_store
        .set_agent_state(&fixture.agent_id, crate::agent::AgentState::Error)
        .expect("a failed turn left the agent in Error");
    // The update waits between its read and its write until the test task acknowledged the
    // worker's run.
    let (read, update_read) = std::sync::mpsc::channel();
    let (acknowledged, acknowledgement) = std::sync::mpsc::channel::<()>();
    crate::agent::agent_write_hook::before_next_write(&fixture.agent_id, move || {
        let _ = read.send(());
        let _ = acknowledgement.recv_timeout(Duration::from_secs(10));
    });
    let (request, owner) = hide_request(&fixture);
    let updated = tokio::spawn(update(
        fixture.runtime.clone(),
        request.session_id,
        request.agent_id,
        owner,
    ));
    if answers_config {
        answer_config_update(listener, &fixture).await;
    } else {
        drop(listener);
    }
    tokio::task::spawn_blocking(move || update_read.recv_timeout(Duration::from_secs(10)))
        .await
        .unwrap()
        .expect("the owner update read the agent");
    let settled = owned
        .settle_remote_dispatch_if_current(&fixture.dispatch, Ok(SUCCESSOR_RUN))
        .expect("the acknowledgement commits");
    assert!(
        matches!(
            settled,
            crate::runtime::state::remote_prompt_owned_state::RemotePromptDispatchSettlement::Settled(_)
        ),
        "the worker's run is acknowledged"
    );
    let _ = acknowledged.send(());
    updated.await.unwrap().expect("the owner update succeeds");
    let live = owned.agent_store.get_agent(&fixture.agent_id).unwrap();
    assert_ne!(live.state(), crate::agent::AgentState::Error);
    assert_eq!(bound_run(&live), Some(SUCCESSOR_RUN));
    restarted_agent(fixture).await
}

// Review P2 (#1850 r9): an alias read the whole agent before the acknowledgement of the next
// turn and records it after; a restart keeps the alias, the turn's run and its state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alias_written_over_an_acknowledgement_keeps_the_acknowledged_turn_after_restart() {
    let restarted = owner_update_written_over_an_acknowledgement(
        "ack-alias",
        false,
        Box::new(|runtime, session_id, agent_id, owner| {
            Box::pin(async move {
                runtime
                    .alias_agent(&session_id, &agent_id, &owner, Some("renamed".to_string()))
                    .await
                    .map(drop)
            })
        }),
    )
    .await;
    assert_eq!(restarted.alias(), Some("renamed"), "the alias is durable");
    assert_ne!(
        restarted.state(),
        crate::agent::AgentState::Error,
        "the alias never writes the failed turn's Error over the acknowledged one"
    );
    assert_eq!(
        bound_run(&restarted),
        Some(SUCCESSOR_RUN),
        "the alias never writes the old binding over the acknowledged turn's run"
    );
}

// Review P2 (#1850 r9): the same for a leased settings update, which waits for its worker
// between reading the agent and writing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settings_update_written_over_an_acknowledgement_keeps_the_acknowledged_turn_after_restart(
) {
    let restarted = owner_update_written_over_an_acknowledgement(
        "ack-settings",
        true,
        Box::new(|runtime, session_id, agent_id, owner| {
            Box::pin(async move {
                runtime
                    .update_agent_config(
                        &session_id,
                        &agent_id,
                        &owner,
                        Some(Some(crate::provider::AgentExecutionMode::Plan)),
                        None,
                        None,
                        None,
                        None,
                    )
                    .await
                    .map(drop)
            })
        }),
    )
    .await;
    assert_eq!(
        restarted.execution_mode_override(),
        Some(crate::provider::AgentExecutionMode::Plan),
        "the settings update is durable"
    );
    assert_ne!(
        restarted.state(),
        crate::agent::AgentState::Error,
        "the settings update never writes the failed turn's Error over the acknowledged one"
    );
    assert_eq!(
        bound_run(&restarted),
        Some(SUCCESSOR_RUN),
        "the settings update never writes the old binding over the acknowledged turn's run"
    );
}

/// A message that has started on the other machine, with two open windows, before its receipt.
struct StartedRemoteMessage {
    app: Arc<Mutex<DaemonApp>>,
    runtime: KernelRuntimeState,
    dispatch: crate::app::KernelRemotePromptDispatch,
    /// The sender's window and another one.
    windows: [String; 2],
}

impl StartedRemoteMessage {
    async fn new(queued: bool) -> Self {
        let mut app = crate::test_support::bootstrap_authenticated_app(
            crate::config::DaemonConfig::for_tests(),
        )
        .unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .unwrap();
        let [sender, other] = ["sender", "other"].map(|client| {
            crate::app::KernelSessionService::new(&mut app)
                .attach(crate::attachment::AttachRequest::new(
                    session.id(),
                    client,
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ))
                .unwrap()
        });
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-1".into(),
                    worker_machine_id: "machine-1".into(),
                    execution_lease_id: "lease-1".into(),
                    leased_agent_id: "leased-agent-1".into(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let owned = &runtime.owned;
        let submitted = owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt: crate::session::PromptQueueItem::new(
                    "pending",
                    sender.id(),
                    agent.id(),
                    "shown with its receipt",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: queued,
                refresh_projection: true,
            })
            .unwrap()
            .unwrap();
        let dispatch = if queued {
            owned
                .advance_next_queued_remote_prompt_dispatch(session.id(), agent.id())
                .unwrap()
                .unwrap()
        } else {
            submitted
        }
        .remote_dispatch
        .expect("the message starts on the other machine");
        Self {
            app,
            windows: [sender, other].map(|window| window.id().to_string()),
            dispatch,
            runtime,
        }
    }

    fn echoes(&self, window: &str) -> Vec<crate::terminal::TerminalOutputRecord> {
        self.runtime
            .owned
            .terminal_stream
            .drain_output_records(&self.dispatch.session_id, window)
            .into_iter()
            .filter(|record| record.kind == crate::terminal::TerminalOutputKind::PromptEcho)
            .collect()
    }
}

/// Whoever finds a message recorded as taken by the other machine finds it in the open windows
/// too. The commit that stores the receipt shows it, a commit that fails does not, and a later
/// acknowledgement does not show it again.
#[tokio::test]
async fn the_receipt_of_a_message_and_its_echo_are_visible_together_and_once() {
    use crate::runtime::state::remote_prompt_owned_state::RemotePromptDispatchSettlement;
    for queued in [true, false] {
        let message = StartedRemoteMessage::new(queued).await;
        let (owned, dispatch) = (&message.runtime.owned, &message.dispatch);
        let echoes = || [0, 1].map(|window| message.echoes(&message.windows[window]));
        let database = rusqlite::Connection::open(owned.durable_state_store.path()).unwrap();
        database
            .execute_batch(
                "CREATE TRIGGER fail_receipt BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'session.prompt_state.updated'
                 BEGIN SELECT RAISE(FAIL, 'injected receipt failure'); END;",
            )
            .unwrap();
        owned
            .settle_remote_dispatch_if_current(dispatch, Ok(SUCCESSOR_RUN))
            .err()
            .expect("the receipt cannot be stored yet");
        assert!(echoes().iter().all(Vec::is_empty), "queued={queued}");
        database
            .execute_batch("DROP TRIGGER fail_receipt;")
            .unwrap();

        assert!(matches!(
            owned
                .settle_remote_dispatch_if_current(dispatch, Ok(SUCCESSOR_RUN))
                .unwrap(),
            RemotePromptDispatchSettlement::Settled(_)
        ));
        let [to_sender, to_other] = echoes();
        assert_eq!(to_sender.len(), usize::from(queued), "queued={queued}");
        assert_eq!(to_other.len(), 1, "queued={queued}");
        let echo = &to_other[0];
        assert_eq!(echo.prompt_id.as_deref(), Some(dispatch.prompt_id.as_str()));
        assert_eq!(echo.agent_id.as_deref(), Some(dispatch.agent_id.as_str()));
        assert!(echo.sequence.is_some(), "the echo names its history row");
        let run = if queued {
            crate::provider::projected_leased_provider_run_id("leased-agent-1", SUCCESSOR_RUN)
        } else {
            SUCCESSOR_RUN.to_string()
        };
        assert_eq!(echo.provider_run_id, run);

        assert!(matches!(
            owned
                .settle_remote_dispatch_if_current(dispatch, Ok(SUCCESSOR_RUN))
                .unwrap(),
            RemotePromptDispatchSettlement::Superseded
        ));
        message
            .runtime
            .finish_remote_prompt_dispatch(dispatch.clone(), Ok(SUCCESSOR_RUN.to_string()))
            .await
            .unwrap();
        assert!(echoes().iter().all(Vec::is_empty), "queued={queued}");
    }
}

/// Two things that can fall between reading what an echo needs and storing the receipt. A window
/// opened there has the message from the history, not from the echo as well. A stop pressed
/// before or in that moment changes nothing: once with the receipt, not at all without one.
#[tokio::test]
async fn a_window_opened_or_a_stop_pressed_just_before_the_receipt_shows_the_message_once() {
    use crate::runtime::prompt_state::RemotePromptDelivery;
    use crate::runtime::state::remote_prompt_owned_state::RemotePromptDispatchSettlement;
    for stop_first in [true, false] {
        let message = StartedRemoteMessage::new(true).await;
        let (owned, dispatch) = (&message.runtime.owned, &message.dispatch);
        let stop = || {
            owned
                .begin_remote_prompt_cancellation(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.source_attachment_id,
                )
                .expect("the stop is accepted")
        };
        if stop_first {
            stop();
        }
        let echo = owned.prepare_remote_dispatch_echo(dispatch, SUCCESSOR_RUN);
        assert!(echo.is_some(), "stop_first={stop_first}");
        let late = crate::app::KernelSessionService::new(&mut *message.app.lock().await)
            .attach(crate::attachment::AttachRequest::new(
                &dispatch.session_id,
                "late",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        if !stop_first {
            stop();
        }
        // The other machine refuses it: the stop ends the turn, nothing is shown.
        assert!(matches!(
            owned
                .settle_remote_dispatch_if_current(
                    dispatch,
                    Err(&DaemonError::RemotePromptRejected {
                        reason: crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
                    }),
                )
                .unwrap(),
            RemotePromptDispatchSettlement::Stopping
        ));
        assert!(message
            .windows
            .iter()
            .all(|window| message.echoes(window).is_empty()));

        match owned
            .commit_remote_dispatch_if_current(
                dispatch,
                RemotePromptDelivery::Delivered(SUCCESSOR_RUN),
                None,
                echo.as_ref(),
            )
            .unwrap()
        {
            RemotePromptDispatchSettlement::Settled(prompt) => {
                assert_eq!(prompt.status(), crate::session::PromptStatus::Cancelling)
            }
            _ => panic!("the receipt is stored under the stop"),
        }
        for window in &message.windows {
            assert_eq!(message.echoes(window).len(), 1, "stop_first={stop_first}");
        }
        assert!(message.echoes(late.id()).is_empty());
        assert_eq!(
            owned
                .operational_history_store
                .load_latest_user_prompt_events(&dispatch.session_id, &dispatch.agent_id, None, 8)
                .unwrap()
                .iter()
                .filter(|row| row.prompt_id.as_deref() == Some(dispatch.prompt_id.as_str()))
                .count(),
            1,
            "the late window reads the message once"
        );
        assert!(matches!(
            owned
                .settle_remote_dispatch_if_current(dispatch, Ok(SUCCESSOR_RUN))
                .unwrap(),
            RemotePromptDispatchSettlement::Superseded
        ));
        assert!(message
            .windows
            .iter()
            .all(|window| message.echoes(window).is_empty()));
    }
}
