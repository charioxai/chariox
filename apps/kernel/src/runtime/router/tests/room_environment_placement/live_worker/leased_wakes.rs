#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
// MP-08/MP-09/MP-10/MP-11 A10: home-ordered wakes for leased agents through
// the real home kernel, real relay and real worker kernel (dev-stub provider).
use super::*;
use crate::durable_state::agent_lifecycle::{self as ledger, Operation, Outcome, Registration};
use crate::transport::relay_client::send_peer_request_via_temporary_connection;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use chariox_relay::protocol::ClientTarget;

/// Real room tools on both kernels; set before the fixture builds configs.
fn with_room_tools() -> HomePersistenceEnvironment {
    HomePersistenceEnvironment::set("CHARIOX_ROOM_AGENT_TOOLS", "1".as_ref())
}

async fn spawn_leased(fixture: &mut LiveWorker, room: &str, model: &str) -> (String, String) {
    fixture.create_slice().await;
    let placement = fixture.placement();
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent":{
            "session_id":room, "provider":"managed-dev-stub", "model":model,
            "slice_ref":"desktop", "worktree_placement":placement
        }}),
    )
    .await
    .expect("spawn a leased agent on the real worker");
    let agent = spawned["AgentSpawned"]["agent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let attached = dispatch_json(
        &fixture.home,
        json!({"AttachToSession":{
            "session_id":room,"client_id":"a10-owner","capability_level":"FullTerminal"
        }}),
    )
    .await
    .unwrap();
    let attachment = attached["SessionAttached"]["attachment"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    (agent, attachment)
}

async fn store(fixture: &LiveWorker) -> crate::durable_state::DurableKernelStateStore {
    fixture.home.app.lock().await.durable_state_store()
}

/// A local delegator task that waits on `source` (the leased delegate).
fn delegator_waiting_on(
    store: &crate::durable_state::DurableKernelStateStore,
    room: &str,
    delegator: &str,
    source: &str,
) -> String {
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::Begin {
            owner: "user-local".into(),
            room: room.into(),
            agent: delegator.into(),
            prompt: "a10-delegator-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("delegator task admitted")
    };
    store
        .agent_lifecycle(Operation::Subscribe {
            task: task.task_id.clone(),
            prompt: "a10-delegator-turn".into(),
            registration: Registration {
                id: "completion-a10-delegate".into(),
                task_id: task.task_id.clone(),
                source_id: source.into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: false,
            },
        })
        .unwrap();
    task.task_id
}

async fn leased_run(fixture: &LiveWorker, room: &str, agent: &str) -> String {
    timeout(Duration::from_secs(10), async {
        loop {
            if let Some(run) = fixture
                .home
                .provider_run_projection
                .list_for_session(room)
                .into_iter()
                .find(|run| {
                    run.agent_instance_id() == Some(agent)
                        && run.state() == crate::provider::ProviderRunState::Running
                })
            {
                break run.id().to_string();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("leased turn projects a running worker run")
}

/// A wake that carried the event's text settles it on receipt, so "delivered" is any state past
/// the submission.
fn is_delivered(state: &str) -> bool {
    matches!(state, "accepted" | "acknowledged" | "handled")
}

async fn eventually<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    timeout(Duration::from_secs(15), async {
        loop {
            if let Some(value) = probe() {
                break value;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// The home projects the worker run just before the worker's backing prompt is
/// active; finish it as soon as it is.
/// The worker's provider ends the leased turn inside the worker kernel; a client request on the
/// hidden backing session is refused, so the fixture settles it the way the kernel does.
pub(super) async fn complete_worker_turn(worker: &CommandRouter, leased_agent_id: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let settled = crate::app::RemoteLeaseRuntime::new(&mut *worker.app.lock().await)
            .settle_leased_prompt(leased_agent_id);
        match settled {
            Ok(_) => return,
            Err(DaemonError::NoActivePrompt { .. }) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(error) => panic!("the worker finishes the leased turn: {error:?}"),
        }
    }
}

/// The Room's local default agent, switched to the dev stub so waking it in a
/// placement test never launches a real provider installed on the host.
async fn local_agent(fixture: &LiveWorker, room: &str, leased: &str) -> String {
    let app = fixture.home.app.lock().await;
    let agent = app
        .agents()
        .list_agents()
        .into_iter()
        .find(|agent| {
            agent.session_id() == room && agent.id() != leased && agent.remote_execution().is_none()
        })
        .expect("the room's local default agent")
        .id()
        .to_string();
    app.agents()
        .update_agent_profile(&agent, Some("dev-stub".into()), None, None)
        .unwrap();
    agent
}

async fn binding(fixture: &LiveWorker, agent: &str) -> crate::agent::RemoteAgentBinding {
    let app = fixture.home.app.lock().await;
    app.agents()
        .get_agent(agent)
        .unwrap()
        .remote_execution()
        .cloned()
        .expect("leased binding")
}

/// The worker's exact receipt for one home prompt, read over the real relay.
async fn worker_receipt(
    fixture: &LiveWorker,
    agent: &str,
    home_prompt: &str,
) -> Option<crate::transport::relay_peer::LeasedPromptReceipt> {
    let remote = binding(fixture, agent).await;
    match send_peer_request_via_temporary_connection(
        &fixture.home_state.config,
        ClientTarget {
            daemon_id: Some(remote.worker_kernel_id.clone()),
            daemon_alias: None,
        },
        RelayPeerRequest::GetLeasedPromptReceipt {
            leased_agent_id: remote.leased_agent_id,
            home_prompt_id: home_prompt.into(),
        },
    )
    .await
    .expect("read-only worker receipt query")
    {
        RelayPeerResponse::LeasedPromptReceiptQueried { receipt } => receipt,
        other => panic!("unexpected receipt response: {other:?}"),
    }
}

#[test]
fn mp10_a10_leased_delegate_completion_wakes_the_home_delegator() {
    run_test(home_completed_leased_turn_wakes_the_home_delegator);
}

#[test]
fn mp10_a10_worker_completed_leased_turn_wakes_the_home_delegator() {
    run_test(worker_completed_leased_turn_wakes_the_home_delegator);
}

async fn home_completed_leased_turn_wakes_the_home_delegator() {
    leased_delegate_completion_wakes_the_home_delegator(false).await
}

/// The path official providers take: the worker finishes the turn and the
/// home learns it from the leased runtime projection.
async fn worker_completed_leased_turn_wakes_the_home_delegator() {
    leased_delegate_completion_wakes_the_home_delegator(true).await
}

/// A leased child finishing its turn is a home-committed task outcome: the
/// local delegator that waits on it receives exactly one completion event.
/// On the base the leased completion never settled the home task, so the
/// delegator kept waiting with nothing in its inbox.
async fn leased_delegate_completion_wakes_the_home_delegator(worker_completes: bool) {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let room = fixture.rooms[0].clone();
    let (child, attachment) = spawn_leased(&mut fixture, &room, "native-tui-idle").await;
    let parent = local_agent(&fixture, &room, &child).await;
    let store = store(&fixture).await;
    delegator_waiting_on(&store, &room, &parent, &child);
    dispatch_json(
        &fixture.home,
        json!({"FocusAgent":{"session_id":room,"agent_id":child}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &fixture.home,
        json!({"SubmitPrompt":{
            "session_id":room,"attachment_id":attachment,"target_agent_id":child,
            "prompt":"MP-10 A10 delegated leased work"
        }}),
    )
    .await
    .expect("submit the delegated turn through the real relay");
    leased_run(&fixture, &room, &child).await;
    fixture
        .home
        .runtime_state
        .record_leased_answer_for_test(&room, &child, "MP-10 A10 delegated answer")
        .unwrap();
    if worker_completes {
        // As in the real drill: the owner watches the delegator meanwhile.
        dispatch_json(
            &fixture.home,
            json!({"FocusAgent":{"session_id":room,"agent_id":parent}}),
        )
        .await
        .unwrap();
        let leased = binding(&fixture, &child).await.leased_agent_id;
        complete_worker_turn(&fixture.worker, &leased).await;
    } else {
        dispatch_json(&fixture.home, json!({"CompletePrompt":{"session_id":room}}))
            .await
            .expect("the leased turn completes on the worker");
    }
    let events = eventually("the delegator's completion event", || {
        let events: Vec<_> = store
            .agent_inbox(&room, &parent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == child)
            .collect();
        (!events.is_empty()).then_some(events)
    })
    .await;
    let child_tasks = store.agent_tasks(Some(&room), Some(&child)).unwrap();
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;
    assert_eq!(events.len(), 1, "one completion event: {events:?}");
    assert_eq!(events[0].kind, "source_completed", "{events:?}");
    // The home history carries the leased turn under its projected run id; the
    // managed stub echoes its input before the answer, a real provider does not.
    let excerpt = events[0].payload["public_answer"]["excerpt"]
        .as_str()
        .unwrap_or_default();
    assert!(
        excerpt.ends_with("MP-10 A10 delegated answer"),
        "MP-08/MP-10/MP-11 R947: completion carries the worker's actual answer: {excerpt}"
    );
    assert!(
        child_tasks.iter().all(|task| task
            .provider_run_id
            .as_deref()
            .is_some_and(|run| run.starts_with("leased:"))),
        "home task binds the exact projected worker run: {child_tasks:?}"
    );
}

// MP-08/MP-10/MP-11 R947: requested replies use the same public answer projection.
#[test]
fn mp10_a10s04_killed_worker_provider_wakes_the_delegator_with_the_exit_status() {
    run_test(killed_worker_provider_wakes_the_delegator_with_the_exit_status);
}

/// The worker's provider process is killed mid-turn. The helper ends failed,
/// never done, and the delegator's wake carries the typed outcome with the exit
/// status instead of a bare "source lost".
async fn killed_worker_provider_wakes_the_delegator_with_the_exit_status() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let room = fixture.rooms[0].clone();
    let (child, attachment) = spawn_leased(&mut fixture, &room, "native-tui-idle").await;
    let parent = local_agent(&fixture, &room, &child).await;
    let store = store(&fixture).await;
    delegator_waiting_on(&store, &room, &parent, &child);
    dispatch_json(
        &fixture.home,
        json!({"FocusAgent":{"session_id":room,"agent_id":child}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &fixture.home,
        json!({"SubmitPrompt":{
            "session_id":room,"attachment_id":attachment,"target_agent_id":child,
            "prompt":"A10-S04 delegated work the provider never finishes"
        }}),
    )
    .await
    .expect("submit the delegated turn through the real relay");
    leased_run(&fixture, &room, &child).await;
    let leased = binding(&fixture, &child).await.leased_agent_id;
    let (backing_session, backing_agent, worker_run) = {
        let mut worker = fixture.worker.app.lock().await;
        let leases = crate::app::RemoteLeaseRuntime::new(&mut worker);
        let (backing_session, backing_agent) = leases
            .leased_agent_backing(&leased)
            .expect("worker backing agent");
        let run = leases
            .leased_agent_provider_run_id(&leased)
            .unwrap()
            .expect("the worker runs the turn");
        (backing_session, backing_agent, run)
    };
    timeout(Duration::from_secs(10), async {
        loop {
            let delivered = fixture
                .worker
                .app
                .lock()
                .await
                .prompt_owner_active_prompt_for_agent_snapshot(&backing_session, &backing_agent)
                .unwrap()
                .is_some_and(|prompt| {
                    prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                });
            if delivered {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("kill the provider only after the worker has delivered its turn");
    let killed =
        crate::provider::ProviderRunTermination::process_exit(137, crate::session::unix_epoch_ms());
    fixture
        .worker
        .runtime_state()
        .fail_provider_run_for_test(&backing_session, &worker_run, killed)
        .await
        .expect("the worker settles the killed turn");
    let events = eventually("the delegator's wake", || {
        let events: Vec<_> = store
            .agent_inbox(&room, &parent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == child)
            .collect();
        (!events.is_empty()).then_some(events)
    })
    .await;
    let child_tasks = store.agent_tasks(Some(&room), Some(&child)).unwrap();
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;

    assert_eq!(events.len(), 1, "one wake: {events:?}");
    assert_eq!(events[0].kind, "source_lost", "{events:?}");
    let outcome = &events[0].payload["public_answer"]["outcome"];
    assert_eq!(outcome["kind"], "provider_crashed", "{events:?}");
    assert!(
        outcome["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("status 137")),
        "the wake carries the exit status: {outcome}"
    );
    assert!(
        child_tasks
            .iter()
            .all(|task| task.state == ledger::ExecutionState::Cancelled),
        "a killed helper is not done: {child_tasks:?}"
    );
}

#[test]
fn mp10_a10_leased_requested_reply_carries_worker_answer() {
    run_test(leased_requested_reply_carries_worker_answer);
}

async fn leased_requested_reply_carries_worker_answer() {
    let excerpt = leased_requested_reply("MP-10 A10 requested reply answer").await;
    assert!(
        excerpt.ends_with("MP-10 A10 requested reply answer"),
        "{excerpt}"
    );
}

/// Row 2044: a final answer that answers a request begins with its beginning, too.
#[test]
fn row2044_a_long_final_answer_to_a_request_says_what_is_missing() {
    run_test(|| async {
        let answer = format!("The number is 4711. {}", "word ".repeat(2_000));
        let excerpt = leased_requested_reply(&answer).await;
        let (shown, line) = excerpt.rsplit_once("\n\n[").unwrap();
        assert!(shown.contains("The number is 4711. word"), "{shown}");
        assert!(line.contains(" more characters. Read the whole answer with"));
    });
}

/// The excerpt the asker gets when a leased agent ends the requested turn with `answer`.
async fn leased_requested_reply(answer: &str) -> String {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let room = fixture.rooms[0].clone();
    let (child, _) = spawn_leased(&mut fixture, &room, SILENT_MODEL).await;
    let parent = local_agent(&fixture, &room, &child).await;
    let store = store(&fixture).await;
    let task = delegator_waiting_on(&store, &room, &parent, "unused-source");
    let mut request = ledger::occurrence(
        &room,
        &child,
        &parent,
        "r947-answer-request",
        "message",
        json!({"message":"return the verified worker result"}),
    );
    request.reply_requested = true;
    // Only an urgent message starts its idle recipient.
    request.urgent = true;
    let Outcome::Event(request) = store
        .agent_lifecycle(Operation::Send {
            task,
            prompt: "a10-delegator-turn".into(),
            event: request,
        })
        .unwrap()
    else {
        panic!("requested reply admitted")
    };
    fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &child)
        .await
        .unwrap();
    leased_run(&fixture, &room, &child).await;
    fixture
        .home
        .runtime_state
        .record_leased_answer_for_test(&room, &child, answer)
        .unwrap();
    let remote = binding(&fixture, &child).await;
    complete_worker_turn(&fixture.worker, &remote.leased_agent_id).await;
    let logical = format!("agent-event-{child}-{}", request.sequence);
    let replies = eventually("the correlated requested reply", || {
        let events: Vec<_> = store
            .agent_inbox(&room, &parent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == logical)
            .collect();
        (!events.is_empty()).then_some(events)
    })
    .await;
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].kind, "source_completed");
    replies[0].payload["public_answer"]["excerpt"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn mp10_a10_wake_to_leased_agent_is_home_ordered_with_one_worker_run() {
    run_test(wake_to_leased_agent_is_home_ordered_with_one_worker_run);
}

/// A durable event for a leased agent is delivered by the home kernel as one
/// leased prompt whose worker acceptance is the event's exact receipt. A lost
/// worker reply (partition after acceptance) is reconciled from the worker's
/// receipt; it never admits a second provider turn. Base: refused outright.
async fn wake_to_leased_agent_is_home_ordered_with_one_worker_run() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let room = fixture.rooms[0].clone();
    let (leased, _) = spawn_leased(&mut fixture, &room, "terminal-echo-a").await;
    let store = store(&fixture).await;
    let Outcome::Event(event) = store
        .agent_lifecycle(Operation::Occur(ledger::occurrence(
            &room,
            &leased,
            "a10-source",
            "a10-occurrence-1",
            "source_completed",
            json!({"summary":"MP-10 A10 source finished"}),
        )))
        .unwrap()
    else {
        panic!("durable occurrence")
    };
    // Partition after acceptance: the worker admits the turn, its reply is lost.
    fixture
        .worker
        .app
        .lock()
        .await
        .relay_client_state()
        .write()
        .await
        .test_lose_next_leased_prompt_response();
    let delivered = fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &leased)
        .await;
    assert!(
        delivered.is_ok(),
        "leased delivery is home-ordered, not refused: {delivered:?}"
    );
    let prompt = format!("agent-event-{leased}-{}", event.sequence);
    let settled = eventually("exact receipt after the lost reply", || {
        store
            .agent_event_for_prompt(&room, &leased, &prompt)
            .unwrap()
            .filter(|event| is_delivered(&event.state))
    })
    .await;
    // Redelivery attempts are idempotent while the turn runs.
    fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &leased)
        .await
        .unwrap();
    let receipt = worker_receipt(&fixture, &leased, &prompt).await;
    let run = leased_run(&fixture, &room, &leased).await;
    let after = store
        .agent_event_for_prompt(&room, &leased, &prompt)
        .unwrap();
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;
    let receipt = receipt.expect("worker holds the exact receipt for the home prompt");
    // MP-08/MP-10/MP-11: the admitted provider can finish before this sample.
    // Its completed receipt still binds the same home prompt and worker run;
    // the identity checks below must hold in either phase.
    assert!(matches!(
        receipt.phase,
        crate::transport::relay_peer::LeasedPromptReceiptPhase::Active
            | crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed
    ));
    // One attempt: the home id carries no retry suffix and still names the
    // single worker run the receipt reports.
    assert_eq!(settled.provider_run_id.as_deref(), Some(run.as_str()));
    assert_eq!(
        run,
        crate::provider::projected_leased_provider_run_id(
            &binding_leased_agent_id(&run),
            &receipt.worker_provider_run_id
        )
    );
    assert!(after.is_some_and(|event| is_delivered(&event.state)));
}

#[test]
fn mp10_a10_urgent_message_steers_a_busy_leased_turn() {
    run_test(urgent_message_steers_a_busy_leased_turn);
}

/// A10-S02: an urgent message to a busy leased agent steers its running
/// worker turn, as it steers a local agent's turn, instead of waiting to run
/// as a new turn. Base: deferred until the running turn ends.
async fn urgent_message_steers_a_busy_leased_turn() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let (room, leased, running) = start_busy_leased_turn(&mut fixture).await;
    let store = store(&fixture).await;
    let event = urgent_message(&store, &room, &leased, "a10-urgent");
    let delivered = fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &leased)
        .await;
    let after = store
        .agent_inbox(&room, &leased, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.sequence == event.sequence);
    let queued = {
        let app = fixture.home.app.lock().await;
        let session = app.sessions().get_session(&room).unwrap();
        session
            .queued_prompts_for_agent(&leased)
            .map_or(0, |queue| queue.len())
    };
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;
    delivered.expect("urgent delivery to a busy leased agent");
    let after = after.expect("the urgent message event");
    assert!(is_delivered(&after.state), "{after:?}");
    assert_eq!(
        after.target_prompt_id.as_deref(),
        Some(running.as_str()),
        "steered into the running turn: {after:?}"
    );
    assert_eq!(queued, 0, "no new turn is queued for the message");
}

#[test]
fn an_inline_parent_brief_steered_into_a_busy_leased_turn_counts_as_read() {
    run_test(inline_parent_brief_steered_into_a_busy_leased_turn_counts_as_read);
}

/// #1364 review round 2: the parent's message is the prompt of its sub-agent, so
/// a steer that carries it must mark the row shown, as the inbox read does.
/// Base: the row stayed unread and went back to pending when the turn settled,
/// so the child that had already done the work was told the same task again.
async fn inline_parent_brief_steered_into_a_busy_leased_turn_counts_as_read() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let (room, leased, running) = start_busy_leased_turn(&mut fixture).await;
    let parent = {
        let app = fixture.home.app.lock().await;
        let parent = app
            .agents()
            .get_session_agents(&room)
            .into_iter()
            .find(|agent| agent.id() != leased && agent.parent_agent_id().is_none())
            .expect("the room's own agent")
            .id()
            .to_string();
        app.agents()
            .set_parent_agent(&leased, Some(crate::agent::AgentRef::local(&parent)))
            .expect("the leased agent is the room agent's sub-agent");
        parent
    };
    let store = store(&fixture).await;
    let mut message = ledger::occurrence(
        &room,
        &leased,
        &parent,
        "a10-brief",
        "message",
        json!({"message": "Fix the parser."}),
    );
    message.urgent = true;
    let Outcome::Event(event) = store.agent_lifecycle(Operation::Occur(message)).unwrap() else {
        panic!("durable message")
    };
    let delivered = fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &leased)
        .await;
    let after = store
        .agent_inbox(&room, &leased, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.sequence == event.sequence);
    let unread = store
        .agent_unread_inbox(&room, &leased, 0, event.sequence, None)
        .unwrap();
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;
    delivered.expect("urgent brief to a busy leased sub-agent");
    let after = after.expect("the brief event");
    assert!(is_delivered(&after.state), "{after:?}");
    assert_eq!(
        after.target_prompt_id.as_deref(),
        Some(running.as_str()),
        "steered into the running turn: {after:?}"
    );
    assert!(
        unread.iter().all(|row| row.sequence != event.sequence),
        "the prompt carried the brief, so it is read: {unread:?}"
    );
}

/// A stand-in that prints nothing. A terminal program's turn ends 50 ms after its last output, so a
/// turn that has to stay open needs one that stays silent.
const SILENT_MODEL: &str = "native-tui-idle";

/// Starts a leased turn that stays running; returns its room, agent and home prompt.
async fn start_busy_leased_turn(fixture: &mut LiveWorker) -> (String, String, String) {
    let room = fixture.rooms[0].clone();
    // Row 1593: use the silent idle stub instead of `terminal-echo-a`. An echoing
    // non-structured stub triggers the worker's 50 ms quiet-output auto-completion
    // (`settle_quiet_leased_prompt_if_needed`), which can clear
    // `active_worker_provider_run_id` before this helper polls it while leaving the
    // stub shell process `Running`.
    let (leased, attachment) = spawn_leased(fixture, &room, SILENT_MODEL).await;
    run_turn(fixture, &room, &attachment, &leased, "MP-10 A10 busy turn").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while binding(fixture, &leased)
        .await
        .active_worker_provider_run_id
        .is_none()
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the worker accepts the busy turn"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let running = {
        let app = fixture.home.app.lock().await;
        let session = app.sessions().get_session(&room).unwrap();
        app.prompt_state_owner()
            .active_prompt_for_agent(&session, &leased)
            .expect("the busy leased turn")
            .id()
            .to_string()
    };
    (room, leased, running)
}

#[test]
fn row_1593_busy_leased_turn_stays_active_past_quiet_output_window() {
    run_test(busy_leased_turn_stays_active_past_quiet_output_window);
}

async fn busy_leased_turn_stays_active_past_quiet_output_window() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let (room, leased, running) = start_busy_leased_turn(&mut fixture).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let worker_run_id = binding(&fixture, &leased)
        .await
        .active_worker_provider_run_id;
    let active_prompt = {
        let app = fixture.home.app.lock().await;
        let session = app.sessions().get_session(&room).unwrap();
        app.prompt_state_owner()
            .active_prompt_for_agent(&session, &leased)
            .map(|prompt| prompt.id().to_string())
    };
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;
    assert!(
        worker_run_id.is_some(),
        "busy leased turn must keep its active worker run id past the quiet-output window"
    );
    assert_eq!(
        active_prompt.as_deref(),
        Some(running.as_str()),
        "busy leased turn must stay active until steered or completed"
    );
}

fn urgent_message(
    store: &crate::durable_state::DurableKernelStateStore,
    room: &str,
    leased: &str,
    occurrence: &str,
) -> ledger::InboxEvent {
    let mut message = ledger::occurrence(
        room,
        leased,
        "a10-peer",
        occurrence,
        "message",
        json!({"message": format!("MP-10 A10 urgent status {occurrence}")}),
    );
    message.urgent = true;
    let Outcome::Event(event) = store.agent_lifecycle(Operation::Occur(message)).unwrap() else {
        panic!("durable message")
    };
    event
}

#[test]
fn mp10_a10_lost_urgent_steer_reply_is_reconciled_from_the_worker_receipt() {
    run_test(lost_urgent_steer_reply_is_reconciled_from_the_worker_receipt);
}

/// #1065 review P2: the worker accepted an urgent steer but its reply was lost.
/// Base: the event stayed uncertain, fenced every later delivery and was
/// blocked for the owner after 120 s, although the worker kept its receipt.
async fn lost_urgent_steer_reply_is_reconciled_from_the_worker_receipt() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let (room, leased, running) = start_busy_leased_turn(&mut fixture).await;
    let store = store(&fixture).await;
    let first = urgent_message(&store, &room, &leased, "a10-urgent-lost");
    fixture
        .worker
        .app
        .lock()
        .await
        .relay_client_state()
        .write()
        .await
        .test_lose_next_leased_steer_response();
    let lost = fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &leased)
        .await;
    let steer = format!("agent-event-{leased}-{}", first.sequence);
    let uncertain = store
        .agent_event_for_prompt(&room, &leased, &steer)
        .unwrap();
    let reconciled = eventually("the worker's receipt settles the lost steer", || {
        store
            .agent_event_for_prompt(&room, &leased, &steer)
            .unwrap()
            .filter(|event| is_delivered(&event.state))
    })
    .await;
    let second = urgent_message(&store, &room, &leased, "a10-urgent-next");
    let next = fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &leased)
        .await;
    let next_event = store
        .agent_inbox(&room, &leased, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.sequence == second.sequence);
    let remote = binding(&fixture, &leased).await;
    let receipt = match send_peer_request_via_temporary_connection(
        &fixture.home_state.config,
        ClientTarget {
            daemon_id: Some(remote.worker_kernel_id.clone()),
            daemon_alias: None,
        },
        RelayPeerRequest::ReconcileLeasedPromptSteerReceipt {
            leased_agent_id: remote.leased_agent_id.clone(),
            steer_id: steer.clone(),
            target_home_prompt_id: running.clone(),
            worker_provider_run_id: remote.active_worker_provider_run_id.clone().unwrap(),
            execution_lease_id: remote.execution_lease_id.clone(),
        },
    )
    .await
    .expect("worker steer receipt query")
    {
        RelayPeerResponse::LeasedPromptReceiptQueried { receipt } => {
            receipt.map(|receipt| receipt.phase)
        }
        other => panic!("unexpected worker response: {other:?}"),
    };
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;
    lost.expect("a lost steer reply is not a delivery failure");
    assert_eq!(
        uncertain.map(|event| event.state),
        Some("uncertain".to_string()),
        "the lost reply leaves the steer uncertain"
    );
    assert_eq!(
        reconciled.target_prompt_id.as_deref(),
        Some(running.as_str())
    );
    assert_eq!(
        receipt,
        Some(crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerAccepted),
        "the worker took the first steer once and was only asked for its receipt"
    );
    next.expect("the next urgent event is delivered");
    let next_event = next_event.expect("the next urgent event");
    assert!(is_delivered(&next_event.state), "{next_event:?}");
    assert_eq!(
        next_event.target_prompt_id.as_deref(),
        Some(running.as_str())
    );
}

#[test]
fn row2597_leased_steer_race_against_sweep_delivers_once_without_error_or_hang() {
    run_test(leased_steer_race_against_sweep_delivers_once_without_error_or_hang);
}

/// Row 2597: concurrent leased steer delivery (direct caller vs background sweep) must deliver
/// the urgent message to the worker once, return the true state without failing the loser or
/// hanging, and keep a second urgent message from failing behind an uncertain first steer.
async fn leased_steer_race_against_sweep_delivers_once_without_error_or_hang() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let (room, leased, running) = start_busy_leased_turn(&mut fixture).await;
    let store = store(&fixture).await;
    let first = urgent_message(&store, &room, &leased, "row2597-leased-race-1");

    let (reached, release) = fixture
        .home
        .runtime_state
        .in_flight_inbox_deliveries
        .pause_next_attempt(Some(first.sequence));
    let home_runtime = fixture.home.runtime_state.clone();
    let room_clone = room.clone();
    let leased_clone = leased.clone();
    let direct = tokio::spawn(async move {
        home_runtime
            .deliver_agent_inbox_with_outcome(&room_clone, &leased_clone)
            .await
    });

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), reached)
            .await
            .expect("leased steer caller reaches admission")
            .expect("reached sequence"),
        first.sequence
    );

    // Background sweep wins durable admission and steers the worker once.
    fixture
        .home
        .runtime_state
        .sweep_agent_lifecycle()
        .await
        .expect("sweep succeeds");
    let _ = release.send(());

    let direct_outcome = tokio::time::timeout(Duration::from_secs(5), direct)
        .await
        .expect("loser must not hang")
        .expect("direct join");
    let first_event = eventually("first leased steer settles", || {
        store
            .agent_inbox(&room, &leased, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.sequence == first.sequence && is_delivered(&event.state))
    })
    .await;
    let notices: Vec<String> = fixture
        .home
        .runtime_state
        .owned
        .operational_history_store
        .load_session_history_entries(&room, Some(&leased))
        .unwrap()
        .into_iter()
        .filter(|entry| entry.kind == crate::history::SessionHistoryEntryKind::Notice)
        .map(|entry| entry.text)
        .collect();

    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;

    assert!(
        direct_outcome.is_ok(),
        "leased steer racing the background sweep must not fail: {direct_outcome:?}"
    );
    assert!(is_delivered(&first_event.state), "{first_event:?}");
    assert_eq!(
        first_event.target_prompt_id.as_deref(),
        Some(running.as_str())
    );
    assert!(
        !notices
            .iter()
            .any(|text| text.contains("delivery is already admitted")),
        "no false already-admitted notice: {notices:?}"
    );
}

fn binding_leased_agent_id(projected: &str) -> String {
    projected
        .strip_prefix("leased:")
        .and_then(|rest| rest.split_once(':'))
        .map(|(leased, _)| leased.to_string())
        .unwrap()
}

/// An independent worker kernel on the fixture relay (placement R) that the
/// test can restart from its own durable state.
struct AgentWorker {
    state: TestState,
    router: Arc<CommandRouter>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

const AGENT_WORKER: &str = "a10-agent-worker";

fn agent_worker_state(fixture: &LiveWorker) -> TestState {
    let mut state = TestState::new();
    state.config.relay_url = fixture.home_state.config.relay_url.clone();
    state.config.relay_token = fixture.home_state.config.relay_token.clone();
    state.config.relay_heartbeat_ms = 50;
    state.config.daemon_id = AGENT_WORKER.into();
    state.config.host_machine_id = "a10-agent-worker-machine".into();
    state
}

async fn start_agent_worker(fixture: &LiveWorker, state: TestState) -> AgentWorker {
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(
            DaemonApp::bootstrap(state.config.clone()).expect("agent worker bootstrap"),
        )),
        2,
    ));
    let (stop, receiver) = watch::channel(false);
    let relay_state = router.app.lock().await.relay_client_state();
    let task = tokio::spawn(
        crate::transport::relay_client::run_daemon_relay_connector_with_router(
            Arc::clone(&router),
            relay_state,
            receiver,
        ),
    );
    eventually_async("the agent worker joins the relay", || async {
        send_peer_request_via_temporary_connection(
            &fixture.home_state.config,
            ClientTarget {
                daemon_id: Some(AGENT_WORKER.into()),
                daemon_alias: None,
            },
            RelayPeerRequest::Ping {
                value: "a10-ready".into(),
            },
        )
        .await
        .ok()
    })
    .await;
    AgentWorker {
        state,
        router,
        stop,
        task,
    }
}

impl AgentWorker {
    /// Stops this worker kernel and starts it again from the same state.
    async fn restart(self, fixture: &LiveWorker) -> AgentWorker {
        let AgentWorker {
            state,
            router,
            stop,
            task,
        } = self;
        let _ = router
            .app
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true);
        let _ = stop.send(true);
        let _ = timeout(Duration::from_secs(5), task).await;
        drop(router);
        wait_for_durable_owner_release(&state.config.durable_state_path()).await;
        start_agent_worker(fixture, state).await
    }

    async fn stop(self) {
        let _ = self
            .router
            .app
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true);
        let _ = self.stop.send(true);
        let _ = timeout(Duration::from_secs(5), self.task).await;
    }

    /// Wait for the exact home prompt's active receipt on the current lease.
    /// An older Running projection on the same lease is not this turn.
    async fn run_for(
        &self,
        fixture: &LiveWorker,
        agent: &str,
        home_prompt: &str,
    ) -> crate::provider::RuntimeProviderRun {
        eventually_async(
            "the current lease projects the exact worker prompt",
            || async {
                let remote = binding(fixture, agent).await;
                let receipt = worker_receipt(fixture, agent, home_prompt).await?;
                if receipt.phase != crate::transport::relay_peer::LeasedPromptReceiptPhase::Active
                    || receipt.execution_lease_id.as_deref()
                        != Some(remote.execution_lease_id.as_str())
                {
                    return None;
                }
                let projected = crate::provider::projected_leased_provider_run_id(
                    &remote.leased_agent_id,
                    &receipt.worker_provider_run_id,
                );
                fixture
                    .home
                    .provider_run_projection
                    .list_for_session(&fixture.rooms[0])
                    .into_iter()
                    .find(|run| {
                        run.id() == projected
                            && run.agent_instance_id() == Some(agent)
                            && run.state() == crate::provider::ProviderRunState::Running
                    })?;
                self.router
                    .app
                    .lock()
                    .await
                    .providers()
                    .get_run(&receipt.worker_provider_run_id)
                    .ok()
            },
        )
        .await
    }
}

async fn eventually_async<T, F: std::future::Future<Output = Option<T>>>(
    what: &str,
    mut probe: impl FnMut() -> F,
) -> T {
    timeout(Duration::from_secs(15), async {
        loop {
            if let Some(value) = probe().await {
                break value;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

async fn spawn_on_agent_worker(fixture: &mut LiveWorker, room: &str) -> String {
    spawn_on_agent_worker_with_model(fixture, room, "native-tui-idle").await
}

async fn spawn_on_agent_worker_with_model(
    fixture: &mut LiveWorker,
    room: &str,
    model: &str,
) -> String {
    let placement = fixture.placement();
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent":{
            "session_id":room, "provider":"managed-dev-stub", "model":model,
            "kernel_ref":AGENT_WORKER, "worktree_placement":placement
        }}),
    )
    .await
    .expect("spawn a leased agent on the independent worker");
    spawned["AgentSpawned"]["agent"]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn owner_attachment(fixture: &LiveWorker, room: &str) -> String {
    let attached = dispatch_json(
        &fixture.home,
        json!({"AttachToSession":{
            "session_id":room,"client_id":"a10-terminal","capability_level":"FullTerminal"
        }}),
    )
    .await
    .unwrap();
    attached["SessionAttached"]["attachment"]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn run_turn(fixture: &LiveWorker, room: &str, attachment: &str, agent: &str, text: &str) {
    dispatch_json(
        &fixture.home,
        json!({"FocusAgent":{"session_id":room,"agent_id":agent}}),
    )
    .await
    .unwrap();
    dispatch_json(
        &fixture.home,
        json!({"SubmitPrompt":{
            "session_id":room,"attachment_id":attachment,"target_agent_id":agent,"prompt":text
        }}),
    )
    .await
    .expect("submit a leased turn through the real relay");
    leased_run(fixture, room, agent).await;
}

#[test]
fn mp10_a10_wake_reaches_a_leased_agent_after_its_worker_restarts() {
    run_test(wake_reaches_a_leased_agent_after_its_worker_restarts);
}

/// The worker kernel restarts between two turns. A durable wake for its
/// leased agent is then delivered by the home over the current lease and
/// settles on the restarted worker's exact receipt. Base: refused outright.
async fn wake_reaches_a_leased_agent_after_its_worker_restarts() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let leased = spawn_on_agent_worker(&mut fixture, &room).await;
    run_turn(
        &fixture,
        &room,
        &attachment,
        &leased,
        "MP-10 A10 turn before restart",
    )
    .await;
    fixture
        .home
        .runtime_state
        .record_leased_answer_for_test(&room, &leased, "MP-10 A10 answer before restart")
        .unwrap();
    if let Err(error) =
        dispatch_json(&fixture.home, json!({"CompletePrompt":{"session_id":room}})).await
    {
        assert!(
            matches!(&error, DaemonError::LocalTransport { operation: "complete remote prompt", message } if message == "completion receipt was superseded"),
            "unexpected completion failure: {error:?}"
        );
        // The independent output pump may settle the same receipt before this
        // explicit completion returns. Require its durable result, not just an error.
        let ledger = store(&fixture).await;
        eventually("the first leased turn settled by the output pump", || {
            ledger
                .agent_tasks(Some(&room), Some(&leased))
                .unwrap()
                .into_iter()
                .find(|task| task.state == ledger::ExecutionState::Done)
        })
        .await;
        let app = fixture.home.app.lock().await;
        let session = app.sessions().get_session(&room).unwrap();
        assert!(app
            .prompt_state_owner()
            .active_prompt_for_agent(&session, &leased)
            .is_none());
    }
    let worker = worker.restart(&fixture).await;
    let store = store(&fixture).await;
    let Outcome::Event(event) = store
        .agent_lifecycle(Operation::Occur(ledger::occurrence(
            &room,
            &leased,
            "a10-source",
            "a10-after-restart",
            "source_completed",
            json!({"summary":"MP-10 A10 wake after worker restart"}),
        )))
        .unwrap()
    else {
        panic!("durable occurrence")
    };
    let prompt = format!("agent-event-{leased}-{}", event.sequence);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let delivered = loop {
        let attempt = fixture
            .home
            .runtime_state
            .deliver_agent_inbox_for_test(&room, &leased)
            .await;
        let current = store.agent_inbox(&room, &leased, 0).unwrap();
        if let Some(event) = current
            .iter()
            .find(|event| is_delivered(&event.state) && event.prompt_id.as_deref() == Some(&prompt))
        {
            break event.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "wake not accepted after the worker restart: last delivery {attempt:?}, inbox {current:?}, binding {:?}",
            binding(&fixture, &leased).await
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let receipt = worker_receipt(&fixture, &leased, &prompt).await;
    let current = binding(&fixture, &leased).await;
    worker.stop().await;
    fixture.stop().await;
    let receipt = receipt.expect("the restarted worker holds the wake's exact receipt");
    assert_eq!(
        receipt.execution_lease_id.as_deref(),
        Some(current.execution_lease_id.as_str()),
        "the wake ran on the current lease"
    );
    assert_eq!(
        delivered.provider_run_id,
        Some(crate::provider::projected_leased_provider_run_id(
            &current.leased_agent_id,
            &receipt.worker_provider_run_id
        ))
    );
}

#[test]
fn an_urgent_message_the_worker_lost_inside_its_delivery_ends_with_the_restart() {
    run_test(|| urgent_message_the_worker_lost_inside_its_delivery_ends(false));
}

/// The agent already has another lease when the home asks: nobody can answer for the old one.
/// Base: the message stayed uncertain for ever and held every later one.
#[test]
fn an_urgent_message_whose_lease_is_gone_ends_too() {
    run_test(|| urgent_message_the_worker_lost_inside_its_delivery_ends(true));
}

/// The worker restarts while it hands an agent's urgent message to the running turn: nobody
/// knows whether the turn had it. It ends as undelivered, is not sent again, and the next
/// message goes on. Base: the home asked the worker for ever and held every later message.
async fn urgent_message_the_worker_lost_inside_its_delivery_ends(lease_replaced: bool) {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let leased = spawn_on_agent_worker(&mut fixture, &room).await;
    run_turn(&fixture, &room, &attachment, &leased, "MP-10 A10 busy turn").await;
    let running = {
        let app = fixture.home.app.lock().await;
        let session = app.sessions().get_session(&room).unwrap();
        app.prompt_state_owner()
            .active_prompt_for_agent(&session, &leased)
            .expect("the busy leased turn")
            .id()
            .to_string()
    };
    worker.run_for(&fixture, &leased, &running).await;
    let store = store(&fixture).await;
    let lost = urgent_message(&store, &room, &leased, "a10-urgent-interrupted");
    let steer = format!("agent-event-{leased}-{}", lost.sequence);
    let remote = binding(&fixture, &leased).await;
    // The worker stored that it began and got no further before it stopped.
    assert!(
        crate::app::RemoteLeaseRuntime::new(&mut *worker.router.app.lock().await)
            .reserve_leased_prompt_steer(
                &remote.leased_agent_id,
                &steer,
                &running,
                remote.active_worker_provider_run_id.as_deref().unwrap(),
            )
            .unwrap()
    );
    worker
        .router
        .app
        .lock()
        .await
        .relay_client_state()
        .write()
        .await
        .test_lose_next_leased_steer_response();
    let _ = fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &leased)
        .await;
    let held = store
        .agent_event_for_prompt(&room, &leased, &steer)
        .unwrap()
        .map(|event| event.state);
    let worker = if lease_replaced {
        let mut replacement = remote.clone();
        replacement.leased_agent_id = "leased-agent-after-a-new-lease".into();
        replacement.active_worker_provider_run_id = None;
        fixture
            .home
            .app
            .lock()
            .await
            .agents()
            .bind_remote_execution(&leased, replacement)
            .unwrap();
        worker
    } else {
        worker.restart(&fixture).await
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    let ended = loop {
        let event = store
            .agent_inbox(&room, &leased, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.sequence == lost.sequence);
        if event
            .as_ref()
            .is_none_or(|event| !matches!(event.state.as_str(), "uncertain" | "submitting"))
            || tokio::time::Instant::now() > deadline
        {
            break event.map(|event| event.state);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    worker.stop().await;
    fixture.stop().await;
    assert_eq!(held.as_deref(), Some("uncertain"));
    assert_ne!(ended.as_deref(), Some("uncertain"), "held for ever");
    assert_ne!(ended.as_deref(), Some("pending"), "it is not sent again");
    assert!(
        !ended.as_deref().is_some_and(is_delivered),
        "nobody can say that it arrived: {ended:?}"
    );
}

/// The owner opens a sudo window for `agent` through the real entry and
/// answers the passkey popup; returns the owner and the verification time.
async fn open_leased_sudo(
    fixture: &LiveWorker,
    room: &str,
    attachment: &str,
    agent: &str,
    window_length: Duration,
) -> (String, std::time::Instant) {
    use crate::local::{ApprovalPasskey, KernelConnectionClass, PasskeyPromptKind};
    let room = room.to_string();
    let attachment = attachment.to_string();
    let agent = agent.to_string();
    crate::runtime::state::SUDO_WINDOW_LENGTH_FOR_TEST
        .lock()
        .unwrap()
        .insert(room.clone(), window_length);
    let owner = fixture
        .home
        .app
        .lock()
        .await
        .sessions()
        .get_session(&room)
        .unwrap()
        .owner_user_id()
        .to_string();
    let state = fixture.home.runtime_state.clone();
    let request = crate::local::SubmitPromptRequest {
        session_id: room.clone(),
        attachment_id: attachment.clone(),
        target_agent_id: Some(agent.clone()),
        prompt: "/sudo MP-10 A10 list the host's sessions".into(),
        attachments: Vec::new(),
    };
    let submitter = owner.clone();
    let submitted = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, &submitter, "a10-terminal")
            .await
    });
    let popup = eventually("the owner's sudo passkey popup", || {
        fixture
            .home
            .runtime_state
            .passkey_prompts_for(&owner)
            .into_iter()
            .find(|prompt| prompt.kind == PasskeyPromptKind::Sudo)
    })
    .await;
    fixture
        .home
        .runtime_state
        .answer_terminal_runtime_interaction(
            &popup.session_id,
            &popup.interaction_id,
            "approve",
            None,
            Some(&owner),
            Some(&ApprovalPasskey::new(OWNER_PASSKEY)),
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .expect("the owner approves with a fresh passkey");
    let verified = std::time::Instant::now();
    timeout(Duration::from_secs(15), submitted)
        .await
        .expect("sudo entry returns")
        .unwrap()
        .expect("the home admits leased elevation");
    (owner, verified)
}

const OWNER_PASSKEY: &str = "a10 fixture owner passkey";

#[test]
fn mp10_a10_leased_sudo_window_is_enforced_on_home_and_worker() {
    run_test(leased_sudo_window_is_enforced_on_home_and_worker);
}

/// Review of the L15 squash (P1): this fixture's worker is not proven to be the owner's (its relay
/// identity carries no Cloud owner), so row 405's owner reach does not apply and the pre-row-405
/// window rules hold; since row 405 the worker forwards and the home alone refuses.
/// The owner opens a sudo window for a leased agent with a fresh passkey.
/// The worker lists the privileged tool only for that agent's elevated turn
/// and forwards each call home, where the same window is checked again. A
/// sibling leased agent on the same worker inherits nothing. When the window
/// expires both kernels refuse. Base: the home refuses leased sudo outright.
async fn leased_sudo_window_is_enforced_on_home_and_worker() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start_with_home_passkey(OWNER_PASSKEY).await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    // MP-10: a silent fixture keeps this turn active until manual completion;
    // echo output can finish it and admit task correction before tool calls.
    let agent =
        spawn_on_agent_worker_with_model(&mut fixture, &room, "controlled-cancel-idle").await;
    let sibling =
        spawn_on_agent_worker_with_model(&mut fixture, &room, "controlled-cancel-idle").await;
    run_turn(
        &fixture,
        &room,
        &attachment,
        &sibling,
        "MP-10 A10 regular sibling turn",
    )
    .await;
    let window_length = Duration::from_secs(8);
    let (owner, verified) =
        open_leased_sudo(&fixture, &room, &attachment, &agent, window_length).await;
    let home_prompt = fixture
        .home
        .runtime_state
        .list_sudo_turns(&owner)
        .pop()
        .unwrap()
        .prompt_id
        .unwrap();
    let run = worker.run_for(&fixture, &agent, &home_prompt).await;
    let token = run.runtime_mcp_auth_token().unwrap().to_string();
    let worker_session = run.session_id().to_string();
    // A client cannot attach to the backing session; the attachment is made inside the worker
    // kernel so the sudo refusal below is still exercised on the leased backing agent.
    let attachment_id = crate::app::KernelSessionService::new(&mut *worker.router.app.lock().await)
        .attach(crate::attachment::AttachRequest::new(
            &worker_session,
            "a10-worker-terminal",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap()
        .id()
        .to_string();
    let worker_owner = worker
        .router
        .app
        .lock()
        .await
        .sessions()
        .get_session(&worker_session)
        .unwrap()
        .owner_user_id()
        .to_string();
    let worker_local_sudo = timeout(
        Duration::from_secs(2),
        worker.router.runtime_state.submit_sudo_prompt(
            crate::local::SubmitPromptRequest {
                session_id: worker_session,
                attachment_id,
                target_agent_id: run.agent_instance_id().map(str::to_owned),
                prompt: "/sudo MP-10 A10 worker-local entry".into(),
                attachments: Vec::new(),
            },
            &worker_owner,
            "a10-worker-terminal",
        ),
    )
    .await;
    let lists = |token: &str| {
        worker
            .router
            .runtime_tool_specs_for_auth_token(token)
            .iter()
            .any(|spec| spec.name == "chariox_kernel_request")
    };
    eventually("the worker lists the tool for the elevated turn", || {
        lists(&token).then_some(())
    })
    .await;
    let request = json!({"request":{"ListSessions":null}});
    let allowed = worker
        .router
        .dispatch_authenticated_runtime_tool_call(&token, "chariox_kernel_request", request.clone())
        .await;
    let sibling_prompt = store(&fixture)
        .await
        .agent_tasks(Some(&room), Some(&sibling))
        .unwrap()
        .pop()
        .unwrap()
        .prompt_id;
    let sibling_run = worker.run_for(&fixture, &sibling, &sibling_prompt).await;
    let sibling_token = sibling_run.runtime_mcp_auth_token().unwrap().to_string();
    let sibling_listed = lists(&sibling_token);
    let sibling_call = worker
        .router
        .dispatch_authenticated_runtime_tool_call(
            &sibling_token,
            "chariox_kernel_request",
            request.clone(),
        )
        .await;
    // The home alone decides: a call naming the sibling's own lease and turn
    // is refused there too, even if a worker were to forward it.
    let sibling_context = worker
        .router
        .runtime_state
        .leased_forward_context(&sibling_run)
        .await
        .unwrap()
        .unwrap();
    // Check the sibling's own current lease and turn over the real relay,
    // then the elevated agent's binding as a positive control.
    let forward = |context, arguments| {
        send_peer_request_via_temporary_connection(
            &worker.state.config,
            ClientTarget {
                daemon_id: Some(fixture.home_state.config.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::ForwardMetaRuntimeTool {
                context,
                tool_name: "chariox_kernel_request".into(),
                arguments,
            },
        )
    };
    let sibling_run_id = crate::provider::projected_leased_provider_run_id(
        &sibling_context.leased_agent_id,
        &sibling_context.worker_provider_run_id,
    );
    let sibling_reach = format!("reach:{sibling_run_id}");
    let gateway_request =
        crate::local::LocalDaemonRequest::ListProjects(crate::local::ListProjectsRequest {
            include_archived: false,
        });
    // The gateway API folds reach refusals into a generic error. Pair its
    // denial with the same identity admitted at home so a stale run cannot pass.
    let sibling_home_gateway = fixture
        .home
        .runtime_state
        .authorize_gateway_request(&sibling_reach, &gateway_request);
    // This fixture has no Cloud owner relationship. Preserve that transport
    // authority at the gateway entry, just as the real relay call below does.
    let gateway = fixture.home.runtime_state.with_relay_peer_authority(
        crate::runtime::relay_peer_authority::RelayPeerAuthority {
            kernel_id: worker.state.config.daemon_id.clone(),
            public_key: worker.state.config.relay_public_key.clone(),
            sender_bound: true,
            owners_kernel: false,
        },
    );
    let sibling_worker_reach = gateway.reach_caller_for_run(&sibling_run_id);
    let sibling_gateway = gateway.authorize_gateway_request(&sibling_reach, &gateway_request);
    let sibling_secret = gateway.authorize_gateway_request(
        &sibling_reach,
        &crate::local::LocalDaemonRequest::OwnerVault(crate::local::OwnerVaultRequest::Reveal {
            id: "entry".into(),
        }),
    );
    let sibling_at_home = forward(sibling_context, request.clone()).await;
    let elevated_context = worker
        .router
        .runtime_state
        .leased_forward_context(&run)
        .await
        .unwrap()
        .unwrap();
    let elevated_at_home = forward(elevated_context.clone(), request.clone()).await;
    // Each current causal binding is required independently. A mismatched
    // prompt, provider run or execution lease must deny at home even while
    // this agent's sudo window is live; a valid request still works afterward.
    let mut stale_prompt = elevated_context.clone();
    stale_prompt.home_prompt_id = Some("a10-previous-home-prompt".into());
    let mut stale_run = elevated_context.clone();
    stale_run.worker_provider_run_id = "a10-previous-worker-run".into();
    let mut stale_lease = elevated_context.clone();
    stale_lease.leased_agent_id = "a10-previous-leased-agent".into();
    let alias_before = fixture
        .home
        .app
        .lock()
        .await
        .sessions()
        .get_session(&room)
        .unwrap()
        .alias()
        .map(str::to_owned);
    let forbidden =
        json!({"request":{"AliasSession":{"session_id":room,"alias":"outdated-request-ran"}}});
    let stale_prompt_result = forward(stale_prompt, forbidden.clone()).await;
    let stale_run_result = forward(stale_run, forbidden.clone()).await;
    let stale_lease_result = forward(stale_lease, forbidden).await;
    let alias_after = fixture
        .home
        .app
        .lock()
        .await
        .sessions()
        .get_session(&room)
        .unwrap()
        .alias()
        .map(str::to_owned);
    let valid_after_denials = forward(elevated_context.clone(), request.clone()).await;
    // Expiry: both ends refuse once the home deadline passes.
    tokio::time::sleep(
        window_length.saturating_sub(verified.elapsed()) + Duration::from_millis(500),
    )
    .await;
    fixture.home.runtime_state.sweep_sudo();
    let home_live_after = fixture.home.runtime_state.list_sudo_turns(&owner);
    let listed_after = lists(&token);
    let expired_call = worker
        .router
        .dispatch_authenticated_runtime_tool_call(&token, "chariox_kernel_request", request.clone())
        .await;
    let expired_at_home = forward(elevated_context, request.clone()).await;
    worker.stop().await;
    fixture.stop().await;
    assert!(
        worker_local_sudo
            .as_ref()
            .is_ok_and(|result| result.as_ref().is_err_and(|error| error
                .to_string()
                .contains("authorized only by its home kernel"))),
        "the worker cannot independently elevate a leased backing agent: {worker_local_sudo:?}"
    );
    let allowed = allowed.expect("the elevated leased turn acts as the host");
    assert!(allowed.ok, "{allowed:?}");
    assert!(
        allowed.payload.to_string().contains("SessionsListed"),
        "{allowed:?}"
    );
    assert!(
        sibling_listed,
        "MP-08/MP-11: native catalog caching retains the interface without sudo authority"
    );
    assert!(
        sibling_call
            .as_ref()
            .is_err_and(|error| error.to_string().contains("sudo authority")),
        "the home refuses an unelevated leased turn the worker forwards: {sibling_call:?}"
    );
    assert!(
        sibling_home_gateway.is_ok(),
        "control: the sibling's live identity reaches the ordinary gateway at home: {sibling_home_gateway:?}"
    );
    assert!(
        sibling_worker_reach
            .as_ref()
            .is_err_and(|error| error.to_string().contains("owner's own workers")),
        "the same live identity is refused because the worker is not the owner's: {sibling_worker_reach:?}"
    );
    assert!(
        sibling_gateway.is_err(),
        "a worker without the owner's relationship cannot use the gateway: {sibling_gateway:?}"
    );
    assert!(
        sibling_secret.is_err(),
        "a private Vault entry cannot be read through the gateway"
    );
    assert!(
        sibling_at_home
            .as_ref()
            .is_err_and(|error| error.to_string().contains("no sudo authority")),
        "the home refuses the sibling's turn: {sibling_at_home:?}"
    );
    assert!(
        matches!(&elevated_at_home, Ok(RelayPeerResponse::MetaRuntimeToolHandled { result }) if result.ok),
        "control: the same path admits the elevated turn: {elevated_at_home:?}"
    );
    assert_eq!(
        alias_after, alias_before,
        "a refused reference changed the real home session"
    );
    for (reference, result) in [
        ("prompt", &stale_prompt_result),
        ("provider run", &stale_run_result),
        ("lease", &stale_lease_result),
    ] {
        let refusal = result
            .as_ref()
            .expect_err("outdated reference reached home dispatch");
        assert!(
            refusal.to_string().contains("no longer current"),
            "{reference}: {refusal}"
        );
    }
    assert!(
        matches!(&valid_after_denials, Ok(RelayPeerResponse::MetaRuntimeToolHandled { result }) if result.ok),
        "valid binding remains usable after the denials: {valid_after_denials:?}"
    );
    // After expiry the home refuses at its forwarded-binding or window fence.
    assert!(
        expired_at_home.is_err(),
        "the home refuses after expiry too: {expired_at_home:?}"
    );
    assert!(
        home_live_after.is_empty(),
        "home window ended: {home_live_after:?}"
    );
    assert!(listed_after, "MP-08/MP-11: the cached interface remains discoverable after expiry; invocation still denies");
    assert!(
        expired_call
            .as_ref()
            .is_err_and(|error| error.to_string().contains("sudo authority")),
        "the home refuses after expiry: {expired_call:?}"
    );
}

#[test]
fn mp10_a10_leased_room_tools_act_at_home_with_the_lease_origin() {
    run_test(leased_room_tools_act_at_home_with_the_lease_origin);
}

/// Placement parity: a leased agent's event and message tools run against
/// the home ledger with its current lease as provider origin, and the worker
/// keeps no task ledger of its own for the backing turn. Base: event tools
/// hit the worker ledger and durable messages lack a provider origin.
async fn leased_room_tools_act_at_home_with_the_lease_origin() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let leased = spawn_on_agent_worker(&mut fixture, &room).await;
    let peer = local_agent(&fixture, &room, &leased).await;
    run_turn(
        &fixture,
        &room,
        &attachment,
        &leased,
        "MP-10 A10 leased room tools",
    )
    .await;
    let store = store(&fixture).await;
    let task = store
        .agent_tasks(Some(&room), Some(&leased))
        .unwrap()
        .pop()
        .expect("the home admitted the leased turn's task");
    let run = worker.run_for(&fixture, &leased, &task.prompt_id).await;
    let token = run.runtime_mcp_auth_token().unwrap().to_string();
    let inbox = worker
        .router
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.inbox",
            json!({"work_id":task.task_id,"origin_prompt_id":task.prompt_id,"after":0}),
        )
        .await;
    let sent = worker
        .router
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.send_agent_message",
            json!({"agent":peer,"message":"MP-10 A10 leased hello","origin_prompt_id":task.prompt_id}),
        )
        .await;
    let peer_inbox = store.agent_inbox(&room, &peer, 0).unwrap();
    let worker_tasks = worker
        .router
        .app
        .lock()
        .await
        .durable_state_store()
        .agent_tasks(None, None)
        .unwrap();
    worker.stop().await;
    fixture.stop().await;
    assert!(
        inbox.as_ref().is_ok_and(|r| r.ok),
        "the leased event tool reads the home ledger: {inbox:?}"
    );
    assert!(
        sent.as_ref().is_ok_and(|r| r.ok),
        "the leased agent sends a durable message: {sent:?}"
    );
    assert!(
        peer_inbox
            .iter()
            .any(|event| event.source_id == leased && event.kind == "message"),
        "the home records the message from the leased agent: {peer_inbox:?}"
    );
    assert!(
        worker_tasks.is_empty(),
        "the worker supervises no task of its own: {worker_tasks:?}"
    );
}

#[test]
fn a_leased_agents_run_call_delegates_in_the_home_room_under_the_lease() {
    run_test(leased_agents_run_delegates_at_home);
}

/// A leased caller's `chariox.agents.run` belongs to the home room and parent tree: its worker
/// joins the home room as the leased agent's child. Base: the call ran against the worker's
/// own context and refused the turn.
async fn leased_agents_run_delegates_at_home() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let leased = spawn_on_agent_worker(&mut fixture, &room).await;
    run_turn(
        &fixture,
        &room,
        &attachment,
        &leased,
        "MP-10 leased agents.run",
    )
    .await;
    let task = store(&fixture)
        .await
        .agent_tasks(Some(&room), Some(&leased))
        .unwrap()
        .pop()
        .expect("the home admitted the leased turn's task");
    let run = worker.run_for(&fixture, &leased, &task.prompt_id).await;
    let token = run.runtime_mcp_auth_token().unwrap().to_string();
    let call = worker.router.dispatch_authenticated_runtime_tool_call(
        &token,
        "chariox.agents.run",
        json!({
            "workers": [{"name": "leasedw", "brief": "MP-10 leased worker"}],
            "origin_prompt_id": task.prompt_id,
        }),
    );
    let at_home = async {
        eventually_async(
            "the worker joins the home room under the leased agent",
            || async {
                let agents = fixture.home.runtime_state.session_agents(&room);
                agents
                    .iter()
                    .find(|agent| agent.alias() == Some("leasedw"))
                    .map(|agent| agent.parent_agent_id().map(str::to_owned))
            },
        )
        .await
    };
    let outcome = tokio::select! {
        result = call => Err(result),
        parent = at_home => Ok(parent),
    };
    worker.stop().await;
    fixture.stop().await;
    match outcome {
        Ok(parent) => assert_eq!(parent.as_deref(), Some(leased.as_str())),
        Err(result) => panic!("the call ended before the home room had its worker: {result:?}"),
    }
}

#[test]
fn mp10_a10_elevated_leased_work_continues_after_a_wake() {
    run_test(elevated_leased_work_continues_after_a_wake);
}

/// The elevated leased turn sets a timer and yields through its worker (the
/// home ledger records both), the worker finishes the turn, and a wake
/// correlated with the same owner work starts a continuation that passes the
/// worker fence and the home window again. Base: the leased continuation was
/// never admitted under the window's work hold.
async fn elevated_leased_work_continues_after_a_wake() {
    leased_work_continues_after_a_wake(false).await;
}

#[test]
fn mp10_a10_worker_restart_resumes_leased_work_without_elevation() {
    run_test(worker_restart_resumes_leased_work_without_elevation);
}

async fn worker_restart_resumes_leased_work_without_elevation() {
    leased_work_continues_after_a_wake(true).await;
}

struct ParkedElevated {
    owner: String,
    agent: String,
    task: String,
    prompt: String,
    registration: String,
}

/// An elevated leased agent whose sudo-bound task waits on a home-owned timer
/// after the worker finished the turn that registered it.
async fn park_elevated_leased_task(
    fixture: &mut LiveWorker,
    worker: &AgentWorker,
    room: &str,
    attachment: &str,
) -> ParkedElevated {
    // MP-10: a silent fixture keeps this turn active until manual completion;
    // echo output can finish it and admit task correction before tool calls.
    let agent = spawn_on_agent_worker_with_model(fixture, room, "controlled-cancel-idle").await;
    let (owner, _) =
        open_leased_sudo(fixture, room, attachment, &agent, Duration::from_secs(1800)).await;
    let window = fixture
        .home
        .runtime_state
        .list_sudo_turns(&owner)
        .pop()
        .expect("live window");
    let task = window.task_id.clone().expect("window bound to owner work");
    let prompt = window.prompt_id.clone().unwrap();
    let first = worker.run_for(fixture, &agent, &prompt).await;
    let token = first.runtime_mcp_auth_token().unwrap().to_string();
    let call = |name: &'static str, args: Value| {
        let worker = &worker;
        let token = token.clone();
        async move {
            worker
                .router
                .dispatch_authenticated_runtime_tool_call(&token, name, args)
                .await
        }
    };
    let timer = call(
        "chariox.events.timer",
        json!({"work_id":task,"origin_prompt_id":prompt,"delay_ms":600000,"label":"a10"}),
    )
    .await
    .expect("the leased timer registers at home");
    let registration = timer.payload["registration_id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        "chariox.events.yield",
        json!({"work_id":task,"origin_prompt_id":prompt,"registration_ids":[registration],
               "inbox_cursor":0,"reason":"MP-10 A10 waits on its timer","deadline_ms":crate::session::unix_epoch_ms() + 600_000}),
    )
    .await
    .expect("the leased yield commits at home");
    fixture
        .home
        .runtime_state
        .record_leased_answer_for_test(room, &agent, "MP-10 A10 waiting on the timer")
        .unwrap();
    let leased = binding(fixture, &agent).await.leased_agent_id;
    complete_worker_turn(&worker.router, &leased).await;
    let store = store(fixture).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let tasks = store.agent_tasks(Some(room), Some(&agent)).unwrap();
        if tasks.iter().any(|t| {
            t.task_id == task
                && t.state == crate::durable_state::agent_lifecycle::ExecutionState::Waiting
        }) {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let windows = fixture.home.runtime_state.list_sudo_turns(&owner);
            let inbox = store.agent_inbox(room, &agent, 0).unwrap();
            panic!("elevated task never waited: tasks {tasks:?}, windows {windows:?}, inbox {inbox:?}, binding {:?}", binding(fixture, &agent).await);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    ParkedElevated {
        owner,
        agent,
        task,
        prompt,
        registration,
    }
}

async fn leased_work_continues_after_a_wake(restart_worker: bool) {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start_with_home_passkey(OWNER_PASSKEY).await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let parked = park_elevated_leased_task(&mut fixture, &worker, &room, &attachment).await;
    let (owner, agent, task, prompt, registration) = (
        parked.owner,
        parked.agent,
        parked.task,
        parked.prompt,
        parked.registration,
    );
    let store = store(&fixture).await;
    // Restart from the same durable state while the home-owned timer wait
    // remains open. Its next correlated turn must run as regular work.
    let worker = if restart_worker {
        worker.restart(&fixture).await
    } else {
        worker
    };
    let Outcome::Event(event) = store
        .agent_lifecycle(Operation::Occur(ledger::occurrence(
            &room,
            &agent,
            &registration,
            "a10-correlated",
            "source_completed",
            json!({"task_id":task,"summary":"MP-10 A10 correlated result"}),
        )))
        .unwrap()
    else {
        panic!("durable occurrence")
    };
    let delivered = fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &agent)
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let accepted = loop {
        let inbox = store.agent_inbox(&room, &agent, 0).unwrap();
        if let Some(e) = inbox
            .iter()
            .find(|e| e.sequence == event.sequence && is_delivered(&e.state))
        {
            break e.clone();
        }
        if tokio::time::Instant::now() >= deadline {
            let tasks = store.agent_tasks(Some(&room), Some(&agent)).unwrap();
            let windows = fixture.home.runtime_state.list_sudo_turns(&owner);
            let retry = fixture
                .home
                .runtime_state
                .deliver_agent_inbox_for_test(&room, &agent)
                .await;
            panic!("continuation not accepted: first delivery {delivered:?}, retry {retry:?}, inbox {inbox:?}, tasks {tasks:?}, windows {windows:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let next = worker
        .run_for(&fixture, &agent, accepted.prompt_id.as_deref().unwrap())
        .await;
    let continuation_context = if restart_worker {
        let app = worker.router.app.lock().await;
        let active = app
            .prompt_owner_active_prompt_for_agent_snapshot(
                next.session_id(),
                next.agent_instance_id().unwrap(),
            )
            .unwrap()
            .expect("the restarted worker holds the continuation");
        Some((
            active.prompt().starts_with("Inbox: "),
            active.hidden_system_context().to_string(),
        ))
    } else {
        None
    };
    let next_token = next.runtime_mcp_auth_token().unwrap().to_string();
    let listed = worker
        .router
        .runtime_tool_specs_for_auth_token(&next_token)
        .iter()
        .any(|spec| spec.name == "chariox_kernel_request");
    let elevated = worker
        .router
        .dispatch_authenticated_runtime_tool_call(
            &next_token,
            "chariox_kernel_request",
            json!({"request":{"ListSessions":null}}),
        )
        .await;
    // MP-08/MP-09/MP-10/MP-11: failure diagnostics contain public causal
    // coordinates only; never format a provider run or its MCP auth token.
    let forward_prompt = worker
        .router
        .runtime_state
        .leased_forward_context(&next)
        .await
        .unwrap()
        .and_then(|context| context.home_prompt_id);
    fixture.home.runtime_state.sweep_sudo();
    let remaining_windows = fixture.home.runtime_state.list_sudo_turns(&owner);
    let home_windows: Vec<_> = remaining_windows
        .iter()
        .map(|window| {
            (
                &window.entry_id,
                &window.task_id,
                &window.prompt_id,
                &window.provider_run_id,
                window.revision,
            )
        })
        .collect();
    let fence_diagnostics = format!(
        "original={prompt}; continuation={:?}; forward={forward_prompt:?}; home_windows={home_windows:?}",
        accepted.prompt_id,
    );
    worker.stop().await;
    fixture.stop().await;
    if let Some((current_wake, context)) = continuation_context {
        assert!(current_wake, "context must belong to this admitted wake");
        assert!(
            context.contains("MP-10 A10 list the host's sessions"),
            "a fresh continuation must retain the original user request"
        );
        assert!(
            context.contains("MP-10 A10 waits on its timer"),
            "a fresh continuation must retain its previous yield state"
        );
    }
    assert!(delivered.is_ok(), "{delivered:?}");
    assert!(accepted.prompt_id.is_some());
    if restart_worker {
        assert!(
            listed,
            "MP-08/MP-11: the cached interface stays listed after restart; invocation denies"
        );
        assert!(elevated.is_err(), "the restarted worker denies elevation");
        assert!(
            remaining_windows.is_empty(),
            "the home ends the lost window"
        );
    } else {
        assert!(
            listed,
            "the continuation lists the tool under the live fence"
        );
        assert!(
            elevated.as_ref().is_ok_and(|r| r.ok),
            "the continuation acts as the host on both ends: {elevated:?}; {fence_diagnostics}"
        );
    }
}

// MP-08/MP-09/MP-10/MP-11: even an unused lease must retain the authenticated
// caller needed to prove absence after restart and safely refresh its binding.
#[test]
fn mp10_a10_idle_leased_agent_admits_its_first_turn_after_worker_restart() {
    run_test(idle_leased_agent_admits_its_first_turn_after_worker_restart);
}

async fn idle_leased_agent_admits_its_first_turn_after_worker_restart() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let leased = spawn_on_agent_worker(&mut fixture, &room).await;
    let before = binding(&fixture, &leased).await;
    assert!(before.active_worker_provider_run_id.is_none());
    let worker = worker.restart(&fixture).await;
    run_turn(
        &fixture,
        &room,
        &attachment,
        &leased,
        "MP-10 A10 first idle turn after restart",
    )
    .await;
    let after = binding(&fixture, &leased).await;
    let home_prompt = fixture
        .home
        .app
        .lock()
        .await
        .prompt_owner_active_prompt_for_agent_snapshot(&room, &leased)
        .unwrap()
        .expect("the home retains the first turn")
        .id()
        .to_string();
    let receipt = worker_receipt(&fixture, &leased, &home_prompt).await;
    worker.stop().await;
    fixture.stop().await;
    assert_ne!(after.execution_lease_id, before.execution_lease_id);
    assert!(
        receipt.is_some(),
        "the new worker holds the actual first-turn receipt"
    );
}

// MP-08/MP-10/MP-11 A10-S05: an owner prompt held behind a leased sudo-bound
// wait stays queued; the home does not retry a local launch for the
// remote-backed agent and report each failed retry to the owner.
#[test]
fn mp10_a10_owner_prompt_behind_leased_sudo_wait_raises_no_launch_retry_notice() {
    run_test(owner_prompt_behind_leased_sudo_wait_raises_no_launch_retry_notice);
}

async fn owner_prompt_behind_leased_sudo_wait_raises_no_launch_retry_notice() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start_with_home_passkey(OWNER_PASSKEY).await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let parked = park_elevated_leased_task(&mut fixture, &worker, &room, &attachment).await;
    dispatch_json(
        &fixture.home,
        json!({"SubmitPrompt":{
            "session_id":room,"attachment_id":attachment,"target_agent_id":parked.agent,
            "prompt":"MP-10 A10-S05 plain owner prompt while elevated work waits"
        }}),
    )
    .await
    .expect("the owner prompt is accepted");
    fixture
        .home
        .runtime_state
        .sweep_agent_lifecycle_for_test()
        .await
        .unwrap();
    let notices = fixture.home.runtime_state.session_notices_for_test(&room);
    worker.stop().await;
    fixture.stop().await;
    assert!(
        !notices
            .iter()
            .any(|text| text.contains("Your message is still waiting")),
        "a leased agent's queued prompt is not retried locally: {notices:?}"
    );
}

// MP-08/MP-09/MP-10/MP-11 A10: supplementary real-relay process source regression.
#[test]
fn mp10_a10_leased_process_runs_on_worker_and_only_home_owns_task() {
    run_test(leased_process_runs_on_worker_and_only_home_owns_task);
}

async fn leased_process_runs_on_worker_and_only_home_owns_task() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let agent =
        spawn_on_agent_worker_with_model(&mut fixture, &room, "controlled-cancel-idle").await;
    run_turn(
        &fixture,
        &room,
        &attachment,
        &agent,
        "MP-10 A10 leased watched process",
    )
    .await;
    let store = store(&fixture).await;
    let task = store
        .agent_tasks(Some(&room), Some(&agent))
        .unwrap()
        .pop()
        .unwrap();
    let run = worker.run_for(&fixture, &agent, &task.prompt_id).await;
    let token = run.runtime_mcp_auth_token().unwrap().to_string();
    let result=worker.router.dispatch_authenticated_runtime_tool_call(&token,"chariox.events.process",
        json!({"work_id":task.task_id,"origin_prompt_id":task.prompt_id,"argv":["/bin/sleep","2"],"label":"MP-10 A10 physical worker source"})).await;
    let mut settled = None;
    if let Ok(result) = &result {
        if let Some(id) = result.payload["wake_id"].as_str() {
            settled = Some(
                eventually("home receives the worker's physical exit", || {
                    store
                        .agent_wakes(Some(&room), Some(&agent))
                        .unwrap()
                        .into_iter()
                        .find(|w| w.id == id && w.state == "exited")
                })
                .await,
            );
        }
    }
    let worker_tasks = worker
        .router
        .app
        .lock()
        .await
        .durable_state_store()
        .agent_tasks(None, None)
        .unwrap();
    let worker_receipts = worker
        .router
        .app
        .lock()
        .await
        .durable_state_store()
        .leased_process_receipts()
        .unwrap();
    let home_receipts = store.leased_process_receipts().unwrap();
    worker.stop().await;
    fixture.stop().await;
    assert!(
        result.is_ok(),
        "leased process must be admitted at home and executed on worker: {result:?}"
    );
    let settled = settled.expect("physical worker exit is projected at home");
    assert_eq!(settled.exit_code, Some(0));
    assert!(
        worker_tasks.is_empty(),
        "worker process receipt must not create another task authority"
    );
    assert_eq!(worker_receipts.len(), 1);
    assert!(
        home_receipts.is_empty(),
        "home must not execute the command"
    );
    assert!(worker_receipts[0].process_start_ticks.is_some());
    assert_eq!(worker_receipts[0].wake.id, settled.id);
}

#[test]
fn mp10_a10_leased_process_match_wakes_the_home_agent_before_the_process_exits() {
    run_test(leased_process_match_wakes_the_home_agent_before_the_process_exits);
}

// A12-S02: the output line a leased watcher was armed on (the test watcher's
// initial passing count) reaches the agent while the process keeps running,
// as for a local watcher, instead of waiting for the process to exit.
async fn leased_process_match_wakes_the_home_agent_before_the_process_exits() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let agent =
        spawn_on_agent_worker_with_model(&mut fixture, &room, "controlled-cancel-idle").await;
    run_turn(
        &fixture,
        &room,
        &attachment,
        &agent,
        "MP-10 A10 leased watched process match",
    )
    .await;
    let store = store(&fixture).await;
    let task = store
        .agent_tasks(Some(&room), Some(&agent))
        .unwrap()
        .pop()
        .unwrap();
    let run = worker.run_for(&fixture, &agent, &task.prompt_id).await;
    let token = run.runtime_mcp_auth_token().unwrap().to_string();
    let result = worker
        .router
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.process",
            json!({"work_id":task.task_id,"origin_prompt_id":task.prompt_id,
                "argv":["/bin/sh","-c","echo 24 passing; sleep 60"],
                "label":"MP-10 A10 leased watcher match","match_text":"passing"}),
        )
        .await;
    let mut matched = None;
    let mut delivered = None;
    if let Ok(result) = &result {
        if let Some(id) = result.payload["wake_id"].as_str() {
            matched = Some(
                eventually("home projects the worker's match", || {
                    store
                        .agent_wakes(Some(&room), Some(&agent))
                        .unwrap()
                        .into_iter()
                        .find(|w| w.id == id && w.state == "running" && w.matched_at_ms.is_some())
                })
                .await,
            );
            // The match is announced on the home session as for a local
            // watcher, while the process still runs.
            delivered = Some(
                eventually("home announces the match while the process runs", || {
                    fixture
                        .home
                        .runtime_state
                        .agent_notices_for_test(&room, &agent)
                        .into_iter()
                        .find(|text| text.contains("printed its match"))
                })
                .await,
            );
        }
    }
    worker.stop().await;
    fixture.stop().await;
    assert!(
        result.is_ok(),
        "leased process must be admitted: {result:?}"
    );
    assert!(matched.is_some(), "the match is projected at home");
    assert!(delivered.is_some(), "the match is announced at home");
}

#[test]
fn mp10_a10_leased_process_settles_from_the_workers_receipt_after_it_lost_the_lease() {
    run_test(leased_process_settles_from_the_workers_receipt_after_it_lost_the_lease);
}

// A12-S02 R: when the worker no longer holds the lease the launch was made under
// (an ordinary worker restart), the home still gets the worker's stored outcome
// instead of waiting out the error bound or declaring the process lost.
async fn leased_process_settles_from_the_workers_receipt_after_it_lost_the_lease() {
    leased_process_after_lease_removal(false).await;
}

#[test]
fn mp10_a10_leased_process_cancels_after_same_worker_lease_replacement() {
    run_test(|| leased_process_after_lease_removal(true));
}

async fn leased_process_after_lease_removal(cancel: bool) {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let agent =
        spawn_on_agent_worker_with_model(&mut fixture, &room, "controlled-cancel-idle").await;
    run_turn(
        &fixture,
        &room,
        &attachment,
        &agent,
        "A12-S02 R leased process",
    )
    .await;
    let store = store(&fixture).await;
    let task = store
        .agent_tasks(Some(&room), Some(&agent))
        .unwrap()
        .pop()
        .unwrap();
    let run = worker.run_for(&fixture, &agent, &task.prompt_id).await;
    let token = run.runtime_mcp_auth_token().unwrap().to_string();
    let remote = binding(&fixture, &agent).await;
    let result = worker
        .router
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.process",
            json!({"work_id":task.task_id,"origin_prompt_id":task.prompt_id,"argv":["/bin/sleep", if cancel {"900"} else {"4"}],"label":"A12-S02 R lost lease"}),
        )
        .await
        .expect("leased process is admitted");
    let id = result.payload["wake_id"].as_str().unwrap().to_string();
    // Removal never blocks on a reap; retry the phased cleanup as the relay path does.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let mut app = worker.router.app.lock().await;
        let mut leases = crate::app::RemoteLeaseRuntime::new(&mut app);
        match leases.destroy_leased_agent(&remote.leased_agent_id) {
            Err(error)
                if crate::pty::cleanup_retained_for_retry(&error)
                    && std::time::Instant::now() < deadline => {}
            result => {
                result.unwrap();
                leases
                    .destroy_execution_lease(&remote.execution_lease_id)
                    .unwrap();
                break;
            }
        }
        drop(app);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if cancel {
        // MP-08 / MP-10 / MP-11: replace the lease without restarting the worker
        // or its supervised launch, then cancel through the home wake ledger.
        let target = || ClientTarget {
            daemon_id: Some(AGENT_WORKER.into()),
            daemon_alias: None,
        };
        let RelayPeerResponse::ExecutionLeaseCreated { lease, .. } =
            send_peer_request_via_temporary_connection(
                &fixture.home_state.config,
                target(),
                RelayPeerRequest::CreateExecutionLease {
                    home_kernel_id: fixture.home_state.config.daemon_id.clone(),
                    home_session_id: room.clone(),
                    home_agent_id: agent.clone(),
                    home_agent_metaagent: false,
                    works_for_a_guest: false,
                    owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("replacement lease is admitted");
        };
        let RelayPeerResponse::LeasedAgentSpawned { leased_agent } =
            send_peer_request_via_temporary_connection(
                &fixture.home_state.config,
                target(),
                RelayPeerRequest::SpawnLeasedAgent {
                    lease_id: lease.id.clone(),
                    provider: "managed-dev-stub".into(),
                    account_profile: "default".into(),
                    model: Some("controlled-cancel-idle".into()),
                    effort: None,
                    service_tier: None,
                    service_tier_inherited: None,
                    execution_mode: None,
                    permission_level: None,
                    workspace_live_sync_mode: None,
                    worktree_id: None,
                    worktree_placement: None,
                },
            )
            .await
            .unwrap()
        else {
            panic!("replacement leased agent is admitted");
        };
        let mut replacement = remote.clone();
        replacement.execution_lease_id = lease.id;
        replacement.leased_agent_id = leased_agent.id;
        replacement.active_worker_provider_run_id = None;
        fixture
            .home
            .app
            .lock()
            .await
            .agents()
            .bind_remote_execution(&agent, replacement)
            .unwrap();
        let receipt = worker
            .router
            .app
            .lock()
            .await
            .durable_state_store()
            .leased_process_receipt(&id)
            .unwrap()
            .unwrap();
        assert_eq!(
            receipt.wake.state, "running",
            "old launch is still live on the same worker"
        );
        store
            .agent_lifecycle(Operation::CancelWake {
                id: id.clone(),
                task: task.task_id.clone(),
                prompt: Some(task.prompt_id.clone()),
                pending: true,
            })
            .unwrap();
    }
    let settled = timeout(Duration::from_secs(20), async {
        loop {
            if let Some(wake) = store
                .agent_wakes(Some(&room), Some(&agent))
                .unwrap()
                .into_iter()
                .find(|w| w.id == id && matches!(w.state.as_str(), "exited" | "lost" | "cancelled"))
            {
                break wake;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    // Always stop the exact launch, including on the red baseline.
    worker.router.shutdown_cleanup().await.unwrap();
    worker.stop().await;
    fixture.stop().await;
    let settled =
        settled.expect("home cancellation must settle the original launch within 20 seconds");
    if cancel {
        assert_eq!(settled.state, "cancelled");
    } else {
        assert_eq!(settled.state, "exited");
        assert_eq!(settled.exit_code, Some(0));
    }
}

#[test]
fn mp10_leased_required_agent_with_a_home_sudo_window_types_without_approval() {
    run_test(leased_required_agent_with_a_home_sudo_window_types_without_approval);
}

/// A Required agent on a worker whose owner holds a live home /sudo window
/// types into its terminal without a question; without the window it asks.
async fn leased_required_agent_with_a_home_sudo_window_types_without_approval() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start_with_home_passkey(OWNER_PASSKEY).await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let placement = fixture.placement();
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent":{
            "session_id":room, "provider":"managed-dev-stub", "model":"controlled-cancel-idle",
            "kernel_ref":AGENT_WORKER, "worktree_placement":placement,
            "permission_level":"required"
        }}),
    )
    .await
    .expect("spawn a Required leased agent on the worker");
    let agent = spawned["AgentSpawned"]["agent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (owner, _) = open_leased_sudo(
        &fixture,
        &room,
        &attachment,
        &agent,
        Duration::from_secs(60),
    )
    .await;
    let home_prompt = fixture
        .home
        .runtime_state
        .list_sudo_turns(&owner)
        .pop()
        .unwrap()
        .prompt_id
        .unwrap();
    let run = worker.run_for(&fixture, &agent, &home_prompt).await;
    let token = run.runtime_mcp_auth_token().unwrap().to_string();
    let call = |tool: &'static str, arguments: serde_json::Value| {
        let router = worker.router.clone();
        let token = token.clone();
        async move {
            timeout(
                Duration::from_secs(5),
                router.dispatch_authenticated_runtime_tool_call(&token, tool, arguments),
            )
            .await
        }
    };
    let opened = call(
        "mcp__chariox__terminal_open",
        json!({"command": ["/bin/cat"]}),
    )
    .await;
    let terminal_id = opened
        .as_ref()
        .ok()
        .and_then(|result| result.as_ref().ok())
        .and_then(|result| result.payload["terminal"]["terminal_id"].as_str())
        .map(str::to_owned);
    let sent = match &terminal_id {
        Some(id) => Some(
            call(
                "mcp__chariox__terminal_send",
                json!({"terminal_id": id, "text": "leased-sudo-input", "enter": true}),
            )
            .await,
        ),
        None => None,
    };
    worker.stop().await;
    fixture.stop().await;
    assert!(
        terminal_id.is_some(),
        "the leased agent opens a terminal: {opened:?}"
    );
    let sent = sent.unwrap();
    assert!(
        sent.as_ref()
            .is_ok_and(|result| result.as_ref().is_ok_and(|result| result.ok)),
        "a live home sudo window covers terminal input, no approval is asked: {sent:?}"
    );
}

mod connectivity;
mod process_requests;
mod provider_stall;

#[cfg(target_os = "linux")]
mod watched_process_fences;

#[test]
fn placed_agent_jobs_use_the_worker_run() {
    run_test(placed_agent_jobs);
}

async fn placed_agent_jobs() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let agent =
        spawn_on_agent_worker_with_model(&mut fixture, &room, "controlled-cancel-idle").await;
    run_turn(&fixture, &room, &attachment, &agent, "placed jobs").await;
    let store = store(&fixture).await;
    let task = store
        .agent_tasks(Some(&room), Some(&agent))
        .unwrap()
        .pop()
        .unwrap();
    let run = worker.run_for(&fixture, &agent, &task.prompt_id).await;
    let token = run.runtime_mcp_auth_token().unwrap();
    let call = |name, args: serde_json::Value| {
        let mut args = args;
        args["work_id"] = json!(task.task_id);
        args["origin_prompt_id"] = json!(task.prompt_id);
        worker
            .router
            .dispatch_authenticated_runtime_tool_call(token, name, args)
    };
    let workspace = run.working_directory().unwrap();
    let marker = workspace.join("placed-job-marker");
    let started = call("chariox.jobs.run", json!({
        "command": ["/bin/sh", "-c", "printf placed > placed-job-marker; printf 'placed-result\\n'"],
        "wait_s": 5
    })).await;
    if let Ok(result) = &started {
        assert!(result.ok, "{result:?}");
        let id = result.payload["job_id"].as_str().expect("job ID");
        let status = call("chariox.jobs.status", json!({"job_id": id}))
            .await
            .unwrap();
        assert_eq!(status.payload["result"]["exit_code"], 0);
        assert_eq!(status.payload["result"]["output_tail"], "placed-result\n");
        let list = call("chariox.jobs.list", json!({})).await.unwrap();
        assert!(list.payload["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|job| job["job_id"] == id));
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "placed");
        let refused = call(
            "chariox.jobs.run",
            json!({
                "command": ["/bin/true"], "cwd": "no-such-directory"
            }),
        )
        .await
        .unwrap();
        assert!(!refused.ok, "{refused:?}");
        assert_eq!(refused.payload["retryable"], false);
        assert!(
            refused.payload["error"]
                .as_str()
                .unwrap()
                .contains("directory"),
            "{refused:?}"
        );
        let pinned = call(
            "chariox.jobs.run",
            json!({"command": ["/bin/true"], "machine": "another-machine"}),
        )
        .await
        .unwrap();
        assert!(!pinned.ok);
        assert_eq!(pinned.payload["retryable"], false);
        assert!(pinned.payload["error"]
            .as_str()
            .unwrap()
            .contains("omit the machine argument"));

        let running = call(
            "chariox.jobs.run",
            json!({"command": ["/bin/sleep", "60"], "wait_s": 0}),
        )
        .await
        .unwrap();
        assert!(running.ok, "{running:?}");
        let id = running.payload["job_id"].as_str().unwrap();
        timeout(Duration::from_secs(10), async {
            loop {
                let status = call("chariox.jobs.status", json!({"job_id": id}))
                    .await
                    .unwrap();
                if status.payload["state"] == "running" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the placed job should be running before the stop");

        dispatch_json(
            &fixture.home,
            json!({"StopSessionProcesses":{"session_id":room,"target":{"kind":"process","process_id":id}}}),
        )
        .await
        .expect("Room owner stops the placed job");

        timeout(Duration::from_secs(10), async {
            loop {
                let status = call("chariox.jobs.status", json!({"job_id": id}))
                    .await
                    .unwrap();
                if !status.payload["result"].is_null() {
                    assert_eq!(status.payload["result"]["outcome"], "cancelled");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the placement should confirm that the process stopped");
    }
    worker.stop().await;
    fixture.stop().await;
    assert!(started.is_ok(), "{started:?}");
}

mod taxonomy_popup;

#[test]
fn row3053_leased_provider_error_keeps_reply_wait_alive_and_delivers_once_after_resume() {
    run_test(leased_provider_error_keeps_reply_wait_alive_and_delivers_once_after_resume);
}

async fn leased_provider_error_keeps_reply_wait_alive_and_delivers_once_after_resume() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let room = fixture.rooms[0].clone();
    let (child, _) = spawn_leased(&mut fixture, &room, "native-tui-idle").await;
    let parent = local_agent(&fixture, &room, &child).await;
    let store = store(&fixture).await;
    let owner = fixture
        .home
        .runtime_state
        .owned
        .session_store
        .get_session(&room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let Outcome::Task(parent_task) = store
        .agent_lifecycle(Operation::Begin {
            owner,
            room: room.clone(),
            agent: parent.clone(),
            prompt: "a10-delegator-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("delegator task admitted")
    };
    let task = parent_task.task_id;

    let mut request = ledger::occurrence(
        &room,
        &child,
        &parent,
        "row3053-leased-reply",
        "message",
        json!({"message": "return the verified worker result"}),
    );
    request.reply_requested = true;
    request.urgent = true;
    let Outcome::Event(request) = store
        .agent_lifecycle(Operation::Send {
            task: task.clone(),
            prompt: "a10-delegator-turn".into(),
            event: request,
        })
        .unwrap()
    else {
        panic!("requested reply admitted");
    };
    let reply_source = format!("agent-event-{child}-{}", request.sequence);

    fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(&room, &child)
        .await
        .unwrap();
    eventually("leased delivery accepted", || {
        store
            .agent_event_for_prompt(&room, &child, &reply_source)
            .unwrap()
            .filter(|event| is_delivered(&event.state))
    })
    .await;
    leased_run(&fixture, &room, &child).await;

    // Fail the running turn on the real worker kernel with a provider error.
    let worker_run = eventually("worker running provider run", || {
        fixture
            .worker
            .runtime_state
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .find(|run| run.state() == crate::provider::ProviderRunState::Running)
    })
    .await;
    let ended = fixture
        .worker
        .runtime_state
        .fail_owned_provider_prompt_with_termination_if_matches(
            worker_run.session_id(),
            worker_run.id(),
            "Verification Required",
            false,
            None,
            None,
            Some(crate::provider::TurnOutcome::new(
                crate::provider::TurnOutcomeKind::Other,
                false,
                "Verification Required",
            )),
        )
        .await
        .unwrap();
    assert!(ended, "worker run had an active prompt to fail");

    // Wait for home to finish settling the failed remote turn (including telling waiters).
    eventually("home settles failed leased turn", || {
        let state = store.agent_task(&reply_source).ok().flatten()?.state;
        let settlement_done = !fixture
            .home
            .runtime_state
            .owned
            .agent_has_pending_remote_prompt_settlement(&room, &child)
            .unwrap_or(true);
        (settlement_done
            && matches!(
                state,
                ledger::ExecutionState::Blocked | ledger::ExecutionState::Cancelled
            ))
        .then_some(state)
    })
    .await;
    fixture
        .home
        .runtime_state
        .sweep_agent_lifecycle()
        .await
        .unwrap();

    let parent_events = store.agent_inbox(&room, &parent, 0).unwrap();
    assert!(
        parent_events.iter().all(|event| {
            event.kind != "source_lost"
                && event.payload["public_answer"]["kind"] != "delegate_gone"
        }),
        "waiting agent on home must not read gone when leased worker stops on provider error: {parent_events:?}"
    );
    let stopped_notices: Vec<_> = parent_events
        .iter()
        .filter(|event| event.kind == "message_turn_failed" && event.source_id == child)
        .collect();
    assert_eq!(
        stopped_notices.len(),
        1,
        "waiting agent must learn leased agent stopped with reason and can be resumed: {parent_events:?}"
    );
    let notice_text = stopped_notices[0].payload["note"]
        .as_str()
        .or_else(|| stopped_notices[0].payload["summary"].as_str())
        .unwrap_or_default();
    assert!(
        notice_text.contains("stopped")
            && notice_text.contains("Verification Required")
            && notice_text.contains("resumed")
            && !notice_text.to_lowercase().contains("gone")
            && !notice_text.contains('\n'),
        "unexpected stopped notice text: {notice_text:?}"
    );
    let leased_task = store.agent_task(&reply_source).unwrap().unwrap();
    assert_eq!(
        leased_task.state,
        ledger::ExecutionState::Blocked,
        "failed leased reply task must stay Blocked for agent resume"
    );

    // Resume the leased agent via the real `agent resume` path on home.
    let agent_b = fixture
        .home
        .runtime_state
        .owned
        .agent_store
        .get_agent(&child)
        .unwrap();
    fixture
        .home
        .runtime_state
        .resolve_blocked_task_command(
            &agent_b,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .expect("agent resume must succeed for leased agent");

    leased_run(&fixture, &room, &child).await;
    fixture
        .home
        .runtime_state
        .record_leased_answer_for_test(&room, &child, "resumed worker findings")
        .unwrap();
    let remote = binding(&fixture, &child).await;
    complete_worker_turn(&fixture.worker, &remote.leased_agent_id).await;

    let replies = eventually("resumed leased reply delivered once", || {
        let events: Vec<_> = store
            .agent_inbox(&room, &parent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == reply_source)
            .collect();
        (!events.is_empty()).then_some(events)
    })
    .await;
    fixture
        .home
        .runtime_state
        .sweep_agent_lifecycle()
        .await
        .unwrap();
    let all_replies: Vec<_> = store
        .agent_inbox(&room, &parent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.source_id == reply_source)
        .collect();
    fixture
        .worker
        .app
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    fixture.stop().await;

    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(all_replies.len(), 1, "{all_replies:?}");
    assert_eq!(all_replies[0].kind, "source_completed");
    assert_eq!(
        all_replies[0].payload["public_answer"]["excerpt"],
        "resumed worker findings"
    );
}

mod whose_words;
