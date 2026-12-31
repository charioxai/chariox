//! Row 2054: an agent reads the answer of an agent it started or asked in another Room of the
//! same owner. It names the exact turn and gets the answer, or why the turn failed; a guest reads none.
use super::*;
use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
use crate::history::HistoryEventKind;
use crate::session::{PromptQueueItem, PromptStatus};

struct Rooms {
    runtime: KernelRuntimeState,
    home: String,
    lead: String,
    other: String,
    /// Started by the lead, works in the other Room.
    helper: String,
    /// The other Room's own agent.
    lane: String,
    _worktrees: [crate::test_support::TestWorktree; 2],
}

async fn rooms(label: &str) -> Rooms {
    let worktrees = [
        crate::test_support::TestWorktree::new(&format!("{label}-home")),
        crate::test_support::TestWorktree::new(&format!("{label}-other")),
    ];
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let mut service = crate::app::KernelSessionService::new(&mut app);
    let (home, lead) = service
        .create_session(worktrees[0].session_request())
        .unwrap();
    let (other, lane) = service
        .create_session(worktrees[1].session_request())
        .unwrap();
    // An agent starts a helper from a turn; these tests need only the bond between the two.
    let mut request = crate::agent::CreateAgentRequest::new(other.id(), "dev-stub")
        .with_alias("helper")
        .with_parent(&lead);
    let bond = request.parent_agent_id.take();
    let helper = service.spawn_agent(request).unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .agent_store
        .set_parent_agent(helper.id(), bond)
        .unwrap();
    let rooms = Rooms {
        runtime,
        home: home.id().into(),
        lead: lead.id().into(),
        other: other.id().into(),
        helper: helper.id().into(),
        lane: lane.id().into(),
        _worktrees: worktrees,
    };
    for (agent, turn) in [(&rooms.helper, "helper-turn"), (&rooms.lane, "lane-turn")] {
        rooms.record(
            agent,
            turn,
            HistoryEventKind::UserPrompt,
            "what it was asked",
        );
        rooms.record(
            agent,
            turn,
            HistoryEventKind::ProviderOutput,
            "the whole answer",
        );
        rooms
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: rooms.other.clone(),
                agent: agent.clone(),
                prompt: turn.into(),
                run: None,
                now: 1,
            })
            .unwrap();
    }
    rooms
}

impl Rooms {
    fn record(&self, agent: &str, turn: &str, kind: HistoryEventKind, text: &str) {
        let role = match kind {
            HistoryEventKind::UserPrompt => crate::history::HistoryEventRole::User,
            _ => crate::history::HistoryEventRole::Assistant,
        };
        let owner = self
            .runtime
            .owned
            .session_store
            .get_session(&self.other)
            .unwrap()
            .owner_user_id()
            .to_owned();
        self.runtime
            .owned
            .operational_history_store
            .append_operational_event(
                kind,
                Some(role),
                Some(text.into()),
                Default::default(),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(self.other.clone()),
                    agent_id: Some(agent.into()),
                    turn_id: Some(turn.into()),
                    prompt_id: Some(turn.into()),
                    public_history_owner_user_id: Some(owner),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    /// What the lead reads of `agent`'s turn, or `None` when it is refused.
    async fn lead_reads(&self, arguments: serde_json::Value) -> Option<Vec<String>> {
        self.lead_result(arguments).await.map(|payload| {
            payload["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|event| event["text"].as_str().unwrap().to_owned())
                .collect()
        })
    }

    async fn lead_result(&self, arguments: serde_json::Value) -> Option<serde_json::Value> {
        let result = self
            .runtime
            .dispatch_meta_runtime_tool_call_for_agent(
                &self.home,
                &self.lead,
                "chariox.history.turn",
                arguments,
            )
            .await
            .ok()?;
        result.ok.then_some(result.payload)
    }

    fn apply(&self, operation: Operation) -> Outcome {
        self.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(operation)
            .unwrap()
    }

    /// The lead asks the lane for a reply and the lane answers in a turn of its own. `resent`: the
    /// first delivery was refused, so the turn runs under a later attempt's id. Returns that id.
    fn lane_answers_a_request(&self, resent: bool, answer: &str, excerpt: &str) -> String {
        self.apply(Operation::Begin {
            owner: "local".into(),
            room: self.home.clone(),
            agent: self.lead.clone(),
            prompt: "lead-turn".into(),
            run: None,
            now: 1,
        });
        let mut request = occurrence(
            &self.other,
            &self.lane,
            &self.lead,
            "request",
            "message",
            serde_json::json!({"message": "Is it done?", "sender_room_id": self.home}),
        );
        request.reply_requested = true;
        let Outcome::Event(request) = self.apply(Operation::Send {
            task: "lead-turn".into(),
            prompt: "lead-turn".into(),
            event: request,
        }) else {
            panic!("the request is admitted")
        };
        let source = request.transport_prompt_id(false);
        let turn = if resent {
            format!("{source}-1798000000000")
        } else {
            source
        };
        self.apply(Operation::Attempt {
            room: self.other.clone(),
            agent: self.lane.clone(),
            sequence: request.sequence,
            prompt: turn.clone(),
            target: None,
            run: None,
            now: 2,
            work: None,
            through: request.sequence,
        });
        self.apply(Operation::Receipt {
            room: self.other.clone(),
            agent: self.lane.clone(),
            sequence: request.sequence,
            state: "accepted".into(),
            now: 3,
        });
        self.apply(Operation::Begin {
            owner: "local".into(),
            room: self.other.clone(),
            agent: self.lane.clone(),
            prompt: turn.clone(),
            run: None,
            now: 4,
        });
        self.record(&self.lane, &turn, HistoryEventKind::ProviderOutput, answer);
        self.apply(Operation::SourceOutcome {
            room: self.other.clone(),
            source: turn.clone(),
            occurrence: format!("task-terminal-{turn}"),
            success: true,
            public_answer: Some(serde_json::json!({
                "agent_id": self.lane, "prompt_id": turn, "excerpt": excerpt,
            })),
            now: 5,
        });
        turn
    }

    /// The lead's inbox holds the answer `agent` gave in `turn`.
    fn tell_lead(&self, agent: &str, turn: &str) {
        self.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(occurrence(
                &self.home,
                &self.lead,
                agent,
                &format!("told-{turn}"),
                "source_completed",
                serde_json::json!({"public_answer": {
                    "agent_id": agent, "prompt_id": turn, "excerpt": "the whole",
                }}),
            )))
            .unwrap();
    }
}

#[tokio::test]
async fn row2054_an_agent_reads_the_answer_of_its_helper_in_another_room() {
    let rooms = rooms("row2054-helper").await;
    let answer = rooms
        .lead_reads(serde_json::json!({"agent_ref": rooms.helper, "turn_ref": "helper-turn"}))
        .await;
    assert_eq!(
        answer,
        Some(vec!["the whole answer".to_owned()]),
        "the answer, and nothing else of the other Room"
    );
    for incomplete in [
        serde_json::json!({"agent_ref": rooms.helper}),
        serde_json::json!({"agent_ref": "helper", "turn_ref": "helper-turn"}),
        serde_json::json!({"turn_ref": "helper-turn"}),
    ] {
        assert_eq!(
            rooms.lead_reads(incomplete.clone()).await,
            None,
            "another Room is read by exact agent and turn: {incomplete}"
        );
    }
}

#[tokio::test]
async fn row2054_an_asked_agents_answer_is_read_once_it_was_told() {
    let rooms = rooms("row2054-asked").await;
    let read = serde_json::json!({"agent_ref": rooms.lane, "turn_ref": "lane-turn"});
    assert_eq!(
        rooms.lead_reads(read.clone()).await,
        None,
        "an agent it neither started nor heard from"
    );
    rooms.tell_lead(&rooms.lane, "lane-turn");
    assert_eq!(
        rooms.lead_reads(read).await,
        Some(vec!["the whole answer".to_owned()])
    );
    rooms.record(
        &rooms.lane,
        "later-turn",
        HistoryEventKind::ProviderOutput,
        "not for the lead",
    );
    assert_eq!(
        rooms
            .lead_reads(serde_json::json!({"agent_ref": rooms.lane, "turn_ref": "later-turn"}))
            .await,
        None,
        "only the turn whose answer it was told"
    );
}

#[tokio::test]
async fn row2054_the_reply_to_a_request_is_read_whatever_id_its_turn_ran_under() {
    for resent in [false, true] {
        let rooms = rooms(&format!("row2054-request-{resent}")).await;
        let turn = rooms.lane_answers_a_request(resent, "the requested answer", "the requested");
        let told = rooms
            .runtime
            .owned
            .durable_state_store
            .agent_inbox(&rooms.home, &rooms.lead, 0)
            .unwrap();
        assert!(
            told.iter()
                .any(|event| event.payload["public_answer"]["prompt_id"] == turn),
            "the lead is told: {told:?}"
        );
        assert_eq!(
            rooms
                .lead_reads(serde_json::json!({"agent_ref": rooms.lane, "turn_ref": turn}))
                .await,
            Some(vec!["the requested answer".to_owned()]),
            "resent: {resent}"
        );
    }
}

#[tokio::test]
async fn row2054_the_lead_reads_past_a_cut_reply_in_another_room() {
    let rooms = rooms("row2054-long").await;
    let answer = format!(
        "{}End of answer 8731",
        "Checking the next file. ".repeat(500)
    );
    use crate::durable_state::agent_lifecycle::answer_excerpt::{event_turn_answer, TurnAnswer};
    let excerpt = event_turn_answer(
        &TurnAnswer {
            before: String::new(),
            last: answer.to_owned(),
        },
        "Read the whole answer with chariox.history.turn",
    );
    assert!(excerpt.missing > 0);
    let turn = rooms.lane_answers_a_request(true, &answer, &excerpt.text);
    let inbox = rooms
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&rooms.home, &rooms.lead, 0)
        .unwrap();
    let notice = inbox
        .iter()
        .map(|event| &event.payload["public_answer"])
        .find(|value| value["prompt_id"] == turn)
        .expect("reply receipt");
    assert_eq!(notice["excerpt"], excerpt.text);
    assert!(!notice["excerpt"]
        .as_str()
        .unwrap()
        .contains("End of answer 8731"));
    let read = rooms
        .lead_reads(serde_json::json!({
            "agent_ref": notice["agent_id"], "turn_ref": notice["prompt_id"],
        }))
        .await;
    assert_eq!(read, Some(vec![answer]));
}

#[tokio::test]
async fn row2054_why_a_helpers_turn_failed_is_read_from_another_room() {
    let rooms = rooms("row2054-failed").await;
    let failure = crate::provider::TurnOutcome::settled(
        crate::git_observer::CompletedTurnSettlementStatus::Failed,
        None,
    );
    rooms
        .runtime
        .owned
        .operational_history_store
        .append_prompt_settlement(
            false,
            &rooms.other,
            &rooms.helper,
            "helper-turn",
            None,
            2,
            "failed",
            Some(&failure),
        )
        .unwrap();
    let read = rooms
        .lead_result(serde_json::json!({"agent_ref": rooms.helper, "turn_ref": "helper-turn"}))
        .await
        .expect("the turn is read");
    assert_eq!(read["outcome"]["kind"], serde_json::json!(failure.kind));
    assert!(!read.to_string().contains("what it was asked"), "{read}");
}

#[tokio::test]
async fn row2054_an_event_of_another_agent_is_not_read_through_the_helper() {
    let rooms = rooms("row2054-event").await;
    let store = &rooms.runtime.owned.operational_history_store;
    let event = |agent: &str| {
        store
            .load_session_events(&rooms.other, Some(agent))
            .unwrap()
            .into_iter()
            .find(|event| event.kind == HistoryEventKind::ProviderOutput)
            .unwrap()
            .event_id
    };
    let read = |event: String| serde_json::json!({"agent_ref": rooms.helper, "turn_ref": event});
    assert_eq!(
        rooms.lead_reads(read(event(&rooms.helper))).await,
        Some(vec!["the whole answer".to_owned()])
    );
    assert_eq!(
        rooms.lead_reads(read(event(&rooms.lane))).await,
        None,
        "the lane is not the helper"
    );
}

#[tokio::test]
async fn row2054_a_guests_turn_reads_no_other_room() {
    let rooms = rooms("row2054-guest").await;
    rooms.tell_lead(&rooms.lane, "lane-turn");
    let session = rooms
        .runtime
        .owned
        .session_store
        .get_session(&rooms.home)
        .unwrap();
    rooms
        .runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(
            &session,
            PromptQueueItem::new(
                "guest-turn",
                "guest-attachment",
                &rooms.lead,
                "read it",
                PromptStatus::Running,
            )
            .with_source_attribution("guest-client", "guest-user"),
            false,
        )
        .unwrap();
    for (agent, turn) in [(&rooms.helper, "helper-turn"), (&rooms.lane, "lane-turn")] {
        assert_eq!(
            rooms
                .lead_reads(serde_json::json!({"agent_ref": agent, "turn_ref": turn}))
                .await,
            None
        );
    }
}
