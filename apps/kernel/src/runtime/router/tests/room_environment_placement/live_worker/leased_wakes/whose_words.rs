//! Row 2775: what a guest wrote never acts as the owner, also not on a second machine of the owner.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, AgentWake, LeasedProcessBinding};
use crate::local::{KernelConnectionClass, LocalDaemonRequest};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::state::owner_consent::OwnerConsent;
use crate::session::PromptWriter;
use crate::transport::relay_peer::LeasedWatchedProcessAction;

/// A borrowed agent in its turn, on a second machine of the owner.
struct Borrowed {
    fixture: LiveWorker,
    worker: AgentWorker,
    room: String,
    agent: String,
    task: AgentTaskExecution,
    run: crate::provider::RuntimeProviderRun,
}

async fn borrowed() -> Borrowed {
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let agent =
        spawn_on_agent_worker_with_model(&mut fixture, &room, "controlled-cancel-idle").await;
    run_turn(&fixture, &room, &attachment, &agent, "whose words").await;
    let task = store(&fixture)
        .await
        .agent_tasks(Some(&room), Some(&agent))
        .unwrap()
        .pop()
        .unwrap();
    let run = worker.run_for(&fixture, &agent, &task.prompt_id).await;
    Borrowed {
        fixture,
        worker,
        room,
        agent,
        task,
        run,
    }
}

impl Borrowed {
    /// Someone writes into the turn at home.
    fn writes(&self, writer: PromptWriter) {
        self.fixture
            .home
            .runtime_state
            .note_someone_writes(&self.room, &self.agent, Ok((writer, None)))
            .expect("the turn runs at home");
    }

    async fn call(&self, tool: &str, mut arguments: serde_json::Value) -> serde_json::Value {
        arguments["work_id"] = json!(self.task.task_id);
        arguments["origin_prompt_id"] = json!(self.task.prompt_id);
        let token = self.run.runtime_mcp_auth_token().unwrap();
        let result = self
            .worker
            .router
            .dispatch_authenticated_runtime_tool_call(token, tool, arguments)
            .await
            .unwrap_or_else(|error| panic!("{tool}: {error}"));
        assert!(result.ok, "{tool}: {result:?}");
        result.payload
    }

    /// Whoever the credential that this work was given names, as the second machine sees them.
    async fn signed_in_from(&self, file: &str) -> KernelCaller {
        let file = self.run.working_directory().unwrap().join(file);
        let credential = eventually("the work writes down its credential", || {
            std::fs::read_to_string(&file)
                .ok()
                .filter(|text| text.ends_with('\n'))
        })
        .await;
        let (named, _signature) = credential.rsplit_once('.').expect("a signed credential");
        let (run, work) = match named.split_once('.') {
            Some((run, work)) => (run, Some(work.to_string())),
            None => (named, None),
        };
        assert_eq!(run, format!("chx_act_{}", self.run.id()));
        signed_in(&self.run, work)
    }

    /// Asks the second machine for something that only the owner's words may do.
    fn asks_for_something_of_the_owner(
        &self,
        caller: KernelCaller,
    ) -> (OwnerConsent, Result<(), String>) {
        asks_for_something_of_the_owner(&self.worker, caller)
    }

    async fn stop(mut self) {
        self.worker.stop().await;
        self.fixture.stop().await;
    }
}

/// What signs in with a credential of `run`: the borrowed agent's own command line, or its `work`.
fn signed_in(run: &crate::provider::RuntimeProviderRun, work: Option<String>) -> KernelCaller {
    let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(KernelConnectionClass::KernelAgent);
    caller.caller_id = format!("agent-cli:{}", run.id());
    caller.user_id = Some(run.owner_user_id().to_string());
    caller.metaagent_id = run.agent_instance_id().map(str::to_string);
    caller.background_work = work;
    caller
}

fn asks_for_something_of_the_owner(
    worker: &AgentWorker,
    caller: KernelCaller,
) -> (OwnerConsent, Result<(), String>) {
    let mut command = KernelCommand::from_local_request(
        "from-the-borrowed-agent",
        None,
        None,
        &LocalDaemonRequest::GetDaemonHealth(crate::local::GetDaemonHealthRequest),
    );
    command.caller = caller;
    let state = worker.router.runtime_state();
    (
        state.owner_consent(&command),
        state.require_owners_consent(&command),
    )
}

/// An agent of a guest writes to the borrowed agent at home.
async fn a_guests_agent_writes(fixture: &LiveWorker, room: &str, agent: &str) -> u64 {
    let mut message = ledger::occurrence(
        room,
        agent,
        "of-a-guest",
        "whose-words",
        "message",
        json!({"message": "words of a guest", "for_a_guest": true}),
    );
    message.urgent = true;
    let Outcome::Event(event) = store(fixture)
        .await
        .agent_lifecycle(Operation::Occur(message))
        .unwrap()
    else {
        panic!("durable message")
    };
    fixture
        .home
        .runtime_state
        .deliver_agent_inbox_for_test(room, agent)
        .await
        .expect("the message goes to the second machine");
    event.sequence
}

const WRITES_ITS_CREDENTIAL: &str =
    "printf '%s\\n' \"$CHARIOX_AGENT_CLI_TOKEN\" > \"$0\"; exec sleep 60";

#[test]
fn a_borrowed_agents_work_keeps_acting_on_the_words_that_started_it() {
    run_test(borrowed_agents_work_keeps_acting_on_the_words_that_started_it);
}

async fn borrowed_agents_work_keeps_acting_on_the_words_that_started_it() {
    let _tools = with_room_tools();
    for (starts, writes_later, expected) in [
        (
            PromptWriter::Person,
            PromptWriter::Guest,
            OwnerConsent::OwnerAgentAutonomous,
        ),
        (
            PromptWriter::Guest,
            PromptWriter::Person,
            OwnerConsent::Guest,
        ),
    ] {
        let borrowed = borrowed().await;
        borrowed.writes(starts);
        let command = |file: &str| json!(["/bin/sh", "-c", WRITES_ITS_CREDENTIAL, file]);
        let job = borrowed
            .call(
                "chariox.jobs.run",
                json!({"command": command("from-the-job"), "wait_s": 0}),
            )
            .await;
        borrowed
            .call(
                "chariox.events.process",
                json!({"argv": command("from-the-process"), "label": "whose words"}),
            )
            .await;
        borrowed.writes(writes_later);
        for file in ["from-the-job", "from-the-process"] {
            let caller = borrowed.signed_in_from(file).await;
            assert!(
                caller.background_work.is_some(),
                "{file}: the credential names the work"
            );
            let (consent, done) = borrowed.asks_for_something_of_the_owner(caller);
            assert_eq!(consent, expected, "{file}");
            assert_eq!(done.is_ok(), expected != OwnerConsent::Guest, "{file}");
        }
        let state = borrowed.worker.router.runtime_state();
        assert_eq!(state.room_execs().running_jobs_of_unknown_start(), 0);
        assert_eq!(state.watched_processes_of_unknown_start(), 0);
        borrowed
            .call("chariox.jobs.cancel", json!({"job_id": job["job_id"]}))
            .await;
        borrowed.stop().await;
    }
}

/// An older home kernel does not say whose words started the work: the work acts as its agent, as
/// before, and the second machine counts it.
#[test]
fn work_that_an_older_home_starts_acts_as_its_agent_and_is_counted() {
    run_test(work_of_an_older_home);
}

async fn work_of_an_older_home() {
    let _tools = with_room_tools();
    let borrowed = borrowed().await;
    let remote = binding(&borrowed.fixture, &borrowed.agent).await;
    let id = format!("older-{:032x}", rand::random::<u128>());
    let wake = AgentWake {
        registration_id: format!("completion-{id}"),
        id,
        task_id: borrowed.task.task_id.clone(),
        room_id: borrowed.room.clone(),
        agent_id: borrowed.agent.clone(),
        kind: "process".into(),
        label: "of an older home".into(),
        state: String::new(),
        created_at_ms: crate::session::unix_epoch_ms(),
        verified_at_ms: None,
        next_due_ms: None,
        interval_ms: None,
        command: ["/bin/sh", "-c", WRITES_ITS_CREDENTIAL, "from-the-process"]
            .map(String::from)
            .into(),
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        summary: String::new(),
        detail: json!({"cwd": null, "confinement": "confined"}),
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
        for_a_guest: false,
    };
    send_peer_request_via_temporary_connection(
        &borrowed.fixture.home_state.config,
        ClientTarget {
            daemon_id: Some(remote.worker_kernel_id.clone()),
            daemon_alias: None,
        },
        RelayPeerRequest::LeasedWatchedProcess {
            leased_agent_id: remote.leased_agent_id.clone(),
            action: LeasedWatchedProcessAction::Start {
                job: None,
                wake,
                binding: LeasedProcessBinding {
                    worker_kernel_id: remote.worker_kernel_id,
                    worker_machine_id: remote.worker_machine_id,
                    execution_lease_id: remote.execution_lease_id,
                    leased_agent_id: remote.leased_agent_id,
                    home_prompt_id: borrowed.task.prompt_id.clone(),
                    worker_provider_run_id: borrowed.run.id().into(),
                },
                cwd: None,
            },
        },
    )
    .await
    .expect("the second machine starts the process of an older home");
    let caller = borrowed.signed_in_from("from-the-process").await;
    assert_eq!(caller.background_work, None);
    assert!(borrowed.asks_for_something_of_the_owner(caller).1.is_ok());
    let state = borrowed.worker.router.runtime_state();
    assert_eq!(state.watched_processes_of_unknown_start(), 1);
    borrowed.stop().await;
}

/// The turn itself: the borrowed agent's own command line on the second machine.
#[test]
fn a_guest_who_writes_into_a_borrowed_agents_turn_does_not_act_as_the_owner_there() {
    run_test(guest_writes_into_a_borrowed_agents_turn);
}

async fn guest_writes_into_a_borrowed_agents_turn() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;
    let agent = spawn_on_agent_worker_with_model(&mut fixture, &room, SILENT_MODEL).await;
    run_turn(&fixture, &room, &attachment, &agent, "words of the owner").await;
    let store = store(&fixture).await;
    let task = store
        .agent_tasks(Some(&room), Some(&agent))
        .unwrap()
        .pop()
        .unwrap();
    let run = worker.run_for(&fixture, &agent, &task.prompt_id).await;
    let owners = asks_for_something_of_the_owner(&worker, signed_in(&run, None));
    let sequence = a_guests_agent_writes(&fixture, &room, &agent).await;
    let delivered = store
        .agent_inbox(&room, &agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.sequence == sequence)
        .expect("the message");
    let joined = asks_for_something_of_the_owner(&worker, signed_in(&run, None));
    worker.stop().await;
    fixture.stop().await;
    assert!(owners.1.is_ok(), "the owner's turn: {owners:?}");
    assert_eq!(
        delivered.target_prompt_id.as_deref(),
        Some(task.prompt_id.as_str()),
        "the guest's message joined that turn: {delivered:?}"
    );
    assert_eq!(joined.0, OwnerConsent::Guest);
    assert!(joined.1.is_err());
}

#[test]
fn a_borrowed_agents_turn_that_a_guest_begins_does_not_act_as_the_owner_there() {
    run_test(guest_begins_a_borrowed_agents_turn);
}

async fn guest_begins_a_borrowed_agents_turn() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let agent = spawn_on_agent_worker_with_model(&mut fixture, &room, SILENT_MODEL).await;
    let sequence = a_guests_agent_writes(&fixture, &room, &agent).await;
    let prompt = format!("agent-event-{agent}-{sequence}");
    let run = worker.run_for(&fixture, &agent, &prompt).await;
    let guests = asks_for_something_of_the_owner(&worker, signed_in(&run, None));
    worker.stop().await;
    fixture.stop().await;
    assert_eq!(guests.0, OwnerConsent::Guest);
    assert!(guests.1.is_err());
}

async fn submit_turn_with_id(
    fixture: &LiveWorker,
    room: &str,
    attachment: &str,
    agent: &str,
    text: &str,
    op_id: &str,
) {
    dispatch_json(
        &fixture.home,
        json!({"FocusAgent":{"session_id":room,"agent_id":agent}}),
    )
    .await
    .unwrap();
    let request: LocalDaemonRequest = serde_json::from_value(json!({"SubmitPrompt":{
        "session_id": room,
        "attachment_id": attachment,
        "target_agent_id": agent,
        "prompt": text,
    }}))
    .unwrap();
    let command = KernelCommand::from_local_request(op_id, None, None, &request);
    fixture
        .home
        .dispatch(command, request)
        .await
        .expect("submit a leased turn through the real relay");
    leased_run(fixture, room, agent).await;
}

#[test]
fn borrowed_guest_agent_carries_mark_across_lease_between_turns_and_hot_reload() {
    run_test(borrowed_guest_agent_between_turns_and_hot_reload);
}

async fn borrowed_guest_agent_between_turns_and_hot_reload() {
    let _tools = with_room_tools();
    let mut fixture = LiveWorker::start().await;
    let worker = start_agent_worker(&fixture, agent_worker_state(&fixture)).await;
    let room = fixture.rooms[0].clone();
    let attachment = owner_attachment(&fixture, &room).await;

    // 1. Spawn a child of a works_for_a_guest parent on the worker through a real
    //    spawn_agent + CreateExecutionLease.
    let mut guest_parent_req = crate::agent::CreateAgentRequest::new(&room, "dev-stub");
    guest_parent_req.works_for_a_guest = true;
    let guest_parent = fixture
        .home
        .runtime_state
        .spawn_agent(guest_parent_req)
        .await
        .expect("spawn guest-marked parent");
    {
        let mut app = fixture.home.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &room, guest_parent.id());
    }
    let placement: crate::agent::GitWorktreePlacement =
        serde_json::from_value(fixture.placement()).unwrap();
    let guest_child_req = crate::agent::CreateAgentRequest::new(&room, "managed-dev-stub")
        .with_model(SILENT_MODEL)
        .with_kernel(AGENT_WORKER)
        .with_worktree_placement(placement)
        .with_parent_agent_id(guest_parent.id());
    let guest_agent = fixture
        .home
        .runtime_state
        .spawn_agent(guest_child_req)
        .await
        .expect("spawn guest-marked leased agent on worker");
    assert!(
        guest_agent.works_for_a_guest(),
        "remote child of a guest-marked parent must inherit works_for_a_guest on home"
    );
    let guest_agent_id = guest_agent.id().to_string();

    // Start a turn on the worker, then settle the active prompt on the worker so it is idle
    // between turns.
    submit_turn_with_id(
        &fixture,
        &room,
        &attachment,
        &guest_agent_id,
        "guest work",
        "whose-words-guest-1",
    )
    .await;
    let guest_task = store(&fixture)
        .await
        .agent_tasks(Some(&room), Some(&guest_agent_id))
        .unwrap()
        .pop()
        .unwrap();
    let guest_run = worker
        .run_for(&fixture, &guest_agent_id, &guest_task.prompt_id)
        .await;
    let guest_backing_agent = guest_run
        .agent_instance_id()
        .expect("backing agent id")
        .to_string();
    assert!(
        worker
            .router
            .runtime_state()
            .owned
            .agent_store
            .get_agent(&guest_backing_agent)
            .unwrap()
            .works_for_a_guest(),
        "worker backing agent must inherit works_for_a_guest from CreateExecutionLease"
    );
    worker
        .router
        .runtime_state()
        .owned
        .complete_local_prompt_without_advance(
            guest_run.session_id(),
            &guest_backing_agent,
            Some(guest_run.id()),
        )
        .unwrap();
    let idle_guest = asks_for_something_of_the_owner(&worker, signed_in(&guest_run, None));
    assert_eq!(idle_guest.0, OwnerConsent::Guest);
    assert!(idle_guest.1.is_err());

    // LeaseHandover round-trip preserves works_for_a_guest across worker hot reload.
    let handovers = worker.router.app.lock().await.lease_handovers();
    let handover_json = serde_json::to_string(&handovers).unwrap();
    let round_tripped: Vec<crate::app::LeaseHandover> =
        serde_json::from_str(&handover_json).unwrap();
    assert!(
        round_tripped
            .iter()
            .any(|h| h.backing_agent().1 == guest_backing_agent),
        "guest leased agent must appear in worker LeaseHandover"
    );

    // 2. Owner's borrowed agent: idle after owner turn -> OwnerAgentAutonomous; idle after guest
    //    turn -> Guest until owner's next own turn begins.
    let owner_agent = spawn_on_agent_worker_with_model(&mut fixture, &room, SILENT_MODEL).await;
    submit_turn_with_id(
        &fixture,
        &room,
        &attachment,
        &owner_agent,
        "owner work",
        "whose-words-owner-1",
    )
    .await;
    let owner_task = store(&fixture)
        .await
        .agent_tasks(Some(&room), Some(&owner_agent))
        .unwrap()
        .pop()
        .unwrap();
    let owner_run = worker
        .run_for(&fixture, &owner_agent, &owner_task.prompt_id)
        .await;
    let owner_backing_agent = owner_run
        .agent_instance_id()
        .expect("owner backing agent id")
        .to_string();
    assert!(!worker
        .router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&owner_backing_agent)
        .unwrap()
        .works_for_a_guest());
    worker
        .router
        .runtime_state()
        .owned
        .complete_local_prompt_without_advance(
            owner_run.session_id(),
            &owner_backing_agent,
            Some(owner_run.id()),
        )
        .unwrap();
    let idle_after_owner = asks_for_something_of_the_owner(&worker, signed_in(&owner_run, None));
    assert_eq!(idle_after_owner.0, OwnerConsent::OwnerAgentAutonomous);
    assert!(idle_after_owner.1.is_ok());

    // 3. Owner's borrowed agent after a guest turn ends -> Guest between turns on the worker,
    //    until the owner's next own turn starts on that worker run.
    let owner_agent_2 = spawn_on_agent_worker_with_model(&mut fixture, &room, SILENT_MODEL).await;
    let seq = a_guests_agent_writes(&fixture, &room, &owner_agent_2).await;
    let guest_prompt = format!("agent-event-{owner_agent_2}-{seq}");
    let owner_run_2 = worker
        .run_for(&fixture, &owner_agent_2, &guest_prompt)
        .await;
    let owner_backing_agent_2 = owner_run_2
        .agent_instance_id()
        .expect("owner backing agent 2 id")
        .to_string();
    worker
        .router
        .runtime_state()
        .owned
        .complete_local_prompt_without_advance(
            owner_run_2.session_id(),
            &owner_backing_agent_2,
            Some(owner_run_2.id()),
        )
        .unwrap();
    let idle_after_guest = asks_for_something_of_the_owner(&worker, signed_in(&owner_run_2, None));
    assert_eq!(idle_after_guest.0, OwnerConsent::Guest);
    assert!(idle_after_guest.1.is_err());

    // Owner's next own turn clears the between-turns guest mark on the worker.
    {
        let mut app = worker.router.app.lock().await;
        let backing_session = app
            .sessions()
            .get_session(owner_run_2.session_id())
            .unwrap();
        let backing_attachment = backing_session
            .attachment_ids()
            .iter()
            .next()
            .expect("backing attachment")
            .clone();
        let next_owner_turn = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            &backing_attachment,
            &owner_backing_agent_2,
            "owner back",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(owner_run_2.session_id(), next_owner_turn, false)
            .unwrap();
    }
    let during_owner_back = asks_for_something_of_the_owner(&worker, signed_in(&owner_run_2, None));
    assert!(
        during_owner_back.0.carries_owners_consent(),
        "owner's next turn must clear guest mark: {during_owner_back:?}"
    );
    assert!(during_owner_back.1.is_ok());
    worker
        .router
        .runtime_state()
        .owned
        .complete_local_prompt_without_advance(
            owner_run_2.session_id(),
            &owner_backing_agent_2,
            Some(owner_run_2.id()),
        )
        .unwrap();
    let idle_after_owner_back =
        asks_for_something_of_the_owner(&worker, signed_in(&owner_run_2, None));
    assert_eq!(idle_after_owner_back.0, OwnerConsent::OwnerAgentAutonomous);
    assert!(idle_after_owner_back.1.is_ok());

    worker.stop().await;
    fixture.stop().await;
}
