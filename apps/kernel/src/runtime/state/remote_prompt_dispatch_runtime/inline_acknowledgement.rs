//! Review P2s (#1850, #1869 r9): a successor started right after a leased turn's ending is
//! acknowledged like any other dispatch, its delivery and the agent state it leaves in one
//! commit under the ending's ownership locks. An owner update or the successor's own failure
//! lands wholly before or wholly after it, alike in memory and after a restart.
use super::lost_worker_run::{delivered_fixture, lose_the_accepted_turn_answering_after};
use super::*;
use std::time::Duration;

const LOST_RUN: &str = "worker-run-lost";
const SUCCESSOR_RUN: &str = "worker-run-successor";

/// How long one side of a race waits for the other. An acknowledgement that does not hold
/// the agent for its whole commit lets the other side finish well within it.
const RACE_WINDOW: Duration = Duration::from_secs(1);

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
    let restarted = tokio::time::timeout(Duration::from_secs(10), async {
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

// #1850: an owner hide changed the agent while the lost turn's Error still held, and writes
// the agent durably only after the inline acknowledgement would have.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_owner_hide_begun_before_an_inline_acknowledgement_never_writes_back_its_old_error() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let fixture = delivered_fixture(&relay_url, "inline-ack-hide-before", LOST_RUN).await;
    let (request, owner) = hide_request(&fixture);
    let runtime = fixture.runtime.clone();
    let submitted = Arc::new(tokio::sync::Notify::new());
    let answer = Arc::new(tokio::sync::Notify::new());
    let (acknowledged, acknowledgement_seen) = std::sync::mpsc::channel();
    crate::durable_prompt_state::idle_commit_hook::after_next(&fixture.agent_id, move || {
        let _ = acknowledged.send(());
    });
    let answer_successor = Arc::clone(&answer);
    crate::agent::hidden_write_hook::before_next_write(&fixture.agent_id, move || {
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

    lose_the_accepted_turn_answering_after(listener, &fixture, LOST_RUN, Some((submitted, answer)))
        .await;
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
