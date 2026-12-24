//! Row 2054: an agent reads the answer of an agent it started or asked in another Room of the
//! same owner. It names the exact turn and gets the answer only; a guest reads none.
use super::*;
use crate::durable_state::agent_lifecycle::{occurrence, Operation};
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
    let helper = service
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(other.id(), "dev-stub")
                .with_alias("helper")
                .with_parent(&lead),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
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
        result.ok.then(|| {
            result.payload["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|event| event["text"].as_str().unwrap().to_owned())
                .collect()
        })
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
