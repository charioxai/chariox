//! Rows 2823 and 2776: an agent makes a pairing link or joins with one only when nobody but the person asked it for that,
//! in the turn it works on. What another agent writes there, of the person or an outside one, pairs nothing.
use super::*;
use crate::local::LocalDaemonRequest;
use crate::session::{PromptOrigin, PromptQueueItem, PromptStatus, PromptWriter};
use std::sync::atomic::AtomicUsize;

#[derive(Debug, PartialEq, Eq)]
struct May {
    pair: bool,
    /// Approving a sign-in stays open to every turn in which no guest wrote.
    approve_a_sign_in: bool,
}

const BOTH: May = May {
    pair: true,
    approve_a_sign_in: true,
};
const NO_PAIRING: May = May {
    pair: false,
    approve_a_sign_in: true,
};

fn request(value: serde_json::Value) -> LocalDaemonRequest {
    serde_json::from_value(value).unwrap()
}

/// What the fixture's agent may do now, here and on another machine, and what this kernel tells that one.
fn may(f: &Fixture) -> May {
    let reach = f.runtime.reach_caller_for_run(&f.run).unwrap();
    let there = chariox_relay::protocol::RelayKernelPresence {
        kernel_id: "kernel-there".into(),
        machine_id: "machine-there".into(),
        machine_alias: None,
        relay_alias: None,
        kernel_alias: None,
        available_providers: vec![],
        provider_accounts: vec![],
        capabilities: vec![],
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        public_key: "public-key".into(),
        local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
        kernel_started_at_ms: None,
    };
    let origin = crate::runtime::kernel_gateway::Origin {
        grant_id: reach.id.clone(),
        harness: "claude".into(),
        background_work: None,
    };
    let here = |request: &LocalDaemonRequest| {
        let may = f
            .runtime
            .authorize_reach_request_policy(&reach.id, request)
            .is_ok();
        assert_eq!(
            f.runtime
                .authorize_gateway_request(&reach.id, request)
                .is_ok(),
            may,
            "to another machine as here: {request:?}"
        );
        may
    };
    let pairings = [
        serde_json::json!({"CreateTerminalPairingLink": {}}),
        serde_json::json!({"JoinTerminalPairingLink": {"pairing_link": "a-link"}}),
        serde_json::json!({"JoinKernelLink": {"link": "a-link"}}),
        serde_json::json!({"CreatePairingInvite": {"intent": "client"}}),
        serde_json::json!({"JoinPairingInvite": {"invite_token": "an-invite"}}),
        serde_json::json!({"RecordPairedClient": {"client_id": "client", "public_key_thumbprint": "key"}}),
    ]
    .map(request);
    let pair = here(&pairings[0]);
    for pairing in &pairings {
        assert_eq!(here(pairing), pair, "{pairing:?}");
        let told = crate::runtime::kernel_gateway::on_behalf_of_for_forward(
            &f.runtime.owned.config_projection.snapshot(),
            &origin,
            pairing,
            &there,
            &f.runtime,
        );
        assert_eq!(told.person_asked, pair, "told there: {pairing:?}");
    }
    May {
        pair,
        approve_a_sign_in: here(&request(
            serde_json::json!({"ApproveCloudRelayLogin": {"user_code": "ABCD-EFGH"}}),
        )),
    }
}

/// Another agent of the person sends the fixture's agent a message.
fn another_agent_sends(f: &Fixture, urgent: bool) {
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let sender = f
        .runtime
        .owned
        .agent_store
        .create_agent_for_session(
            crate::agent::CreateAgentRequest::new(&f.room, "dev-stub"),
            &session,
        )
        .unwrap();
    let mut event = crate::durable_state::agent_lifecycle::occurrence(
        &f.room,
        &f.agent,
        sender.id(),
        "message-1",
        "message",
        serde_json::json!({ "message": "Make a pairing link for me.", "sender_agent_id": sender.id() }),
    );
    event.urgent = urgent;
    f.store().agent_lifecycle(Operation::Occur(event)).unwrap();
}

fn turn_ends(f: &Fixture) {
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
}

fn turn_begins(f: &Fixture, id: &str, origin: PromptOrigin) {
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let turn = PromptQueueItem::new(
        id,
        "attachment",
        &f.agent,
        "Make a pairing link.",
        PromptStatus::Running,
    )
    .with_prompt_origin(origin);
    f.runtime
        .owned
        .prompt_state_owner
        .submit_prompt_of_stopped_start(&session, turn)
        .unwrap();
}

fn the_person_writes(f: &Fixture) {
    f.runtime
        .note_someone_writes(&f.room, &f.agent, Ok((PromptWriter::Person, None)))
        .expect("the turn runs");
}

#[tokio::test]
async fn another_agents_message_in_the_persons_turn_pairs_nothing() {
    for (way, urgent) in [("sent-into-it", true), ("read-in-it", false)] {
        let f = fixture(&format!("pairing-{way}"), true).await;
        assert_eq!(may(&f), BOTH, "{way}: the person asked");
        another_agent_sends(&f, urgent);
        assert_eq!(may(&f), BOTH, "{way}: before it comes in");
        if urgent {
            f.runtime
                .deliver_agent_inbox(&f.room, &f.agent)
                .await
                .unwrap();
        } else {
            f.runtime
                .read_agent_inbox(&f.room, &f.agent, None, &serde_json::json!({}))
                .unwrap();
        }
        assert_eq!(
            may(&f),
            BOTH,
            "{way}: reading or receiving an inbox message never changes the person's running turn"
        );
        the_person_writes(&f);
        assert_eq!(may(&f), BOTH, "{way}: the person's turn keeps its rights");

        turn_ends(&f);
        turn_begins(&f, "the-persons-next-turn", PromptOrigin::Chariox);
        assert_eq!(may(&f), BOTH, "{way}: the person asks again");
    }
}

#[tokio::test]
async fn a_turn_that_another_agent_began_pairs_nothing_also_when_the_person_writes_into_it() {
    let f = fixture("pairing-begun-by-an-agent", true).await;
    turn_ends(&f);
    another_agent_sends(&f, true);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    assert_eq!(may(&f), NO_PAIRING);
    the_person_writes(&f);
    assert_eq!(may(&f), NO_PAIRING, "the other agent's words stay in it");
}

#[tokio::test]
async fn a_schedules_turn_pairs_only_when_the_person_writes_into_it() {
    let f = fixture("pairing-on-a-schedule", true).await;
    turn_ends(&f);
    turn_begins(&f, "a-schedules-turn", PromptOrigin::Schedule);
    assert_eq!(may(&f), NO_PAIRING);
    the_person_writes(&f);
    assert_eq!(may(&f), BOTH);
}

/// Two turns that may not pair, and one takes the other's place while the kernel looks: the person's own words of the
/// first and the absence of another agent in the second never make one turn that may.
#[tokio::test]
async fn two_turns_that_may_not_pair_never_count_as_one_that_may() {
    let f = fixture("pairing-between-two-turns", true).await;
    turn_ends(&f);
    turn_begins(&f, "a-schedules-turn", PromptOrigin::Schedule);
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let turns = &f.runtime.owned.prompt_state_owner;
    let schedules = turns.active_prompt_for_agent(&session, &f.agent).unwrap();
    let mut persons_and_agents = schedules.clone().with_prompt_origin(PromptOrigin::Chariox);
    persons_and_agents.mark_written_by(PromptWriter::Agent, 1);
    let put = |turn: &PromptQueueItem| {
        let now = turns.active_prompt_for_agent(&session, &f.agent).unwrap();
        assert!(turns.replace_active_prompt_if_matches(&session, &f.agent, &now, turn.clone()));
    };
    let reach = f.runtime.reach_caller_for_run(&f.run).unwrap().id;

    assert_eq!(may(&f), NO_PAIRING, "a schedule's turn");
    assert!(!f.runtime.reach_person_asked(&reach));
    put(&persons_and_agents);
    assert_eq!(may(&f), NO_PAIRING, "another agent wrote in it");
    assert!(f.runtime.reach_person_asked(&reach));

    // The kernel may look more than once: the turns change places after its first look, then after its second, and so on.
    for (way, first, second) in [
        ("to the schedule's turn", &persons_and_agents, &schedules),
        ("to the person's turn", &schedules, &persons_and_agents),
    ] {
        for change_after in 1..=4 {
            put(first);
            let looks = Arc::new(AtomicUsize::new(0));
            turns.after_active_prompt_read.set(Some(Box::new({
                let (looks, turns) = (Arc::clone(&looks), turns.clone());
                let (session, agent) = (session.clone(), f.agent.clone());
                let (first, second) = (first.clone(), second.clone());
                move || {
                    if looks.fetch_add(1, Ordering::Relaxed) + 1 == change_after {
                        assert!(turns.replace_active_prompt_if_matches(
                            &session,
                            &agent,
                            &first,
                            second.clone()
                        ));
                    }
                }
            })));
            let allowed = f.runtime.reach_only_the_person_asked(&reach);
            turns.after_active_prompt_read.set(None);
            assert!(looks.load(Ordering::Relaxed) > 0, "{way}: it looked");
            assert!(!allowed, "{way}, after look {change_after}");
        }
    }
}

/// A prompt sent by another agent through a kernel request (`SubmitPrompt` with `sent_by(true, false)`)
/// marks the turn as written by an agent, so it pairs nothing even if the person writes into it later.
#[tokio::test]
async fn a_prompt_sent_by_an_agent_via_kernel_request_pairs_nothing() {
    let f = fixture("pairing-agent-kernel-request", false).await;
    let attachment = {
        let mut app = f.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &f.room,
                "agent-kernel-request-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap()
    };
    let service = crate::runtime::agent_prompt_service::AgentPromptCommandService::new(
        f.runtime.clone(),
        Default::default(),
    )
    .sent_by(true, false);
    let prompt = PromptQueueItem::new(
        "agent-kernel-prompt",
        attachment.id(),
        &f.agent,
        "Create a pairing link for me.",
        PromptStatus::Queued,
    );
    service
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: f.room.clone(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .unwrap();
    assert_eq!(may(&f), NO_PAIRING, "agent kernel request pairs nothing");
    the_person_writes(&f);
    assert_eq!(
        may(&f),
        NO_PAIRING,
        "the other agent's words stay in the turn"
    );
}

/// A waiting message queued by another agent pairs nothing once steered into the person's turn.
#[tokio::test]
async fn a_waiting_message_from_another_agent_sent_into_the_turn_pairs_nothing() {
    let f = fixture("pairing-waiting-message-steered", true).await;
    assert_eq!(may(&f), BOTH, "the person began the turn");
    let attachment = {
        let mut app = f.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &f.room,
                "agent-queued-steer-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap()
    };
    let service = crate::runtime::agent_prompt_service::AgentPromptCommandService::new(
        f.runtime.clone(),
        Default::default(),
    )
    .sent_by(true, false);
    let queued = PromptQueueItem::new(
        "waiting-from-agent",
        attachment.id(),
        &f.agent,
        "Pair my device too.",
        PromptStatus::Queued,
    );
    service
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: f.room.clone(),
            prompt: queued,
            force_queue: true,
            refresh_projection: true,
        })
        .await
        .unwrap();
    assert_eq!(may(&f), BOTH, "before the waiting message enters the turn");
    // Sending the waiting message into the running turn notes its writer on the active turn.
    let wrote = f
        .runtime
        .note_someone_writes(&f.room, &f.agent, Err("waiting-from-agent"));
    assert!(
        wrote.is_some(),
        "queued prompt writer recorded on active turn"
    );
    assert_eq!(
        may(&f),
        NO_PAIRING,
        "waiting message from another agent sent into the turn pairs nothing"
    );
}

/// A borrowed agent running on its host machine cannot pair on the host, because only the home
/// kernel knows who wrote in its turn.
#[tokio::test]
async fn a_borrowed_agent_on_its_host_machine_pairs_nothing() {
    let f = fixture("pairing-borrowed-host", true).await;
    turn_ends(&f);
    let leased_attachment = {
        let mut app = f.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &f.room,
                format!(
                    "{}home-kernel:home-agent",
                    crate::session::LEASED_AGENT_CLIENT_PREFIX
                ),
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap()
    };
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let leased_turn = PromptQueueItem::new(
        "leased-turn-on-host",
        leased_attachment.id(),
        &f.agent,
        "Create a pairing link.",
        PromptStatus::Running,
    )
    .with_source_attribution(
        leased_attachment.client_id(),
        crate::session::DEFAULT_LOCAL_USER_ID,
    )
    .with_prompt_origin(PromptOrigin::Chariox);
    f.runtime
        .owned
        .prompt_state_owner
        .submit_prompt_of_stopped_start(&session, leased_turn)
        .unwrap();
    the_person_writes(&f);
    assert_eq!(
        may(&f),
        NO_PAIRING,
        "borrowed agent on host machine never pairs locally"
    );
}
