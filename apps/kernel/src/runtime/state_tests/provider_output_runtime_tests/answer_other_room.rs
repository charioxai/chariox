// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2054: an agent reads the answer of an agent it started or asked in another Room of the
//! same owner. It names the exact turn and gets the answer, or why the turn failed; a guest reads none.
use super::*;
use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
use crate::history::HistoryEventKind;
use crate::session::{PromptQueueItem, PromptStatus};
use crate::transport::runtime_tools::RuntimeToolResult;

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

impl Rooms {
    async fn lead_history_read(&self, arguments: serde_json::Value) -> RuntimeToolResult {
        self.runtime
            .dispatch_meta_runtime_tool_call_for_agent(
                &self.home,
                &self.lead,
                "chariox.history.read",
                arguments,
            )
            .await
            .unwrap()
    }

    fn event_id_of(&self, agent: &str, turn: &str, kind: HistoryEventKind) -> String {
        self.runtime
            .owned
            .operational_history_store
            .load_session_events(&self.other, Some(agent))
            .unwrap()
            .into_iter()
            .find(|event| {
                event.kind == kind
                    && event.prompt_id.as_deref().or(event.turn_id.as_deref()) == Some(turn)
            })
            .unwrap()
            .event_id
    }
}

#[tokio::test]
async fn row2054_a_200_kib_answer_in_another_room_is_read_whole_across_turn_and_read() {
    let rooms = rooms("row2054-long-answer").await;
    // >200 KiB UTF-8 (< 64K chars so public_history stores it whole), using 4-byte
    // characters plus mixed multi-byte/escaped text so page cuts land across multi-byte
    // and escaped boundaries.
    let long_answer = format!(
        "{}{}END-MARKER-界é—🚀",
        "🚀".repeat(54_000),
        "é—界🚀\"\\\n".repeat(1_500),
    );
    assert!(
        long_answer.len() > 200 * 1024,
        "test answer must exceed 200 KiB: {} bytes",
        long_answer.len()
    );
    assert!(
        long_answer.chars().count() < 64 * 1024,
        "test answer fits in one stored public_history page: {} chars",
        long_answer.chars().count()
    );

    for (agent, turn) in [(&rooms.helper, "helper-long"), (&rooms.lane, "lane-long")] {
        rooms.record(agent, turn, HistoryEventKind::UserPrompt, "long prompt");
        rooms.record(agent, turn, HistoryEventKind::ProviderOutput, &long_answer);
        rooms.apply(Operation::Begin {
            owner: "local".into(),
            room: rooms.other.clone(),
            agent: agent.clone(),
            prompt: turn.into(),
            run: None,
            now: 10,
        });
    }
    rooms.tell_lead(&rooms.lane, "lane-long");

    for (agent, turn) in [(&rooms.helper, "helper-long"), (&rooms.lane, "lane-long")] {
        let turn_result = rooms
            .lead_result(serde_json::json!({"agent_ref": agent, "turn_ref": turn}))
            .await
            .expect("history.turn succeeds for authorized long answer");
        let (turn_content, turn_payload) =
            crate::runtime::state::mcp_tool_content::runtime_tool_content_ordered(turn_result, &[]);
        assert_ne!(
            turn_payload["chariox_truncated"], true,
            "history.turn must fit within the 64 KiB MCP limit without preview fallback"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(turn_content[0]["text"].as_str().unwrap())
                .unwrap(),
            turn_payload
        );
        let events = turn_payload["events"].as_array().unwrap();
        assert_eq!(
            events.len(),
            1,
            "only the public answer from the other Room"
        );
        let first = &events[0];
        let event_ref = first["event_ref"].as_str().unwrap().to_owned();
        let first_text = first["text"].as_str().unwrap();
        assert!(!first_text.is_empty());
        assert_eq!(first["truncated"], true);
        let mut offset = first["next_offset"]
            .as_u64()
            .expect("truncated history.turn event must report next_offset");
        assert_eq!(
            offset as usize,
            first_text.chars().count(),
            "next_offset must match exact char boundary where history.turn cut"
        );

        let mut assembled = first_text.to_owned();
        let mut pages = 0usize;
        for _ in 0..32 {
            let read = rooms
                .lead_history_read(serde_json::json!({"event_ref": event_ref, "offset": offset}))
                .await;
            assert!(
                read.ok,
                "page {pages} at offset {offset} must succeed: {read:?}"
            );
            let (content, payload) =
                crate::runtime::state::mcp_tool_content::runtime_tool_content_ordered(
                    read.payload,
                    &[],
                );
            assert_ne!(
                payload["chariox_truncated"], true,
                "history.read page must fit within the 64 KiB MCP limit"
            );
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(content[0]["text"].as_str().unwrap())
                    .unwrap(),
                payload
            );
            let part = payload["event"]["text"].as_str().unwrap();
            assert!(!part.is_empty());
            assembled.push_str(part);
            pages += 1;
            if let Some(next) = payload["next_offset"].as_u64() {
                assert_eq!(next as usize, assembled.chars().count());
                offset = next;
            } else {
                assert_eq!(payload["event"]["truncated"], false);
                break;
            }
        }
        assert!(
            pages >= 3,
            "238 KiB answer must require multiple history.read pages: {pages}"
        );
        assert_eq!(assembled.len(), long_answer.len());
        assert_eq!(assembled, long_answer);

        // UserPrompt ("long prompt") in the other Room stays unreadable via history.read.
        let prompt_ref = rooms.event_id_of(agent, turn, HistoryEventKind::UserPrompt);
        let prompt_read = rooms
            .lead_history_read(serde_json::json!({"event_ref": prompt_ref}))
            .await;
        assert!(!prompt_read.ok, "prompt in another Room must not be read");
    }

    // Row 2763: ASCII answer > 65,536 chars is stored whole in public_history (truncated=false);
    // history.turn cuts within 64 KiB JSON and history.read pages through all 70,000 chars.
    let long_ascii = "a".repeat(70_000);
    rooms.record(
        &rooms.helper,
        "helper-ascii-over-64k",
        HistoryEventKind::ProviderOutput,
        &long_ascii,
    );
    rooms.apply(Operation::Begin {
        owner: "local".into(),
        room: rooms.other.clone(),
        agent: rooms.helper.clone(),
        prompt: "helper-ascii-over-64k".into(),
        run: None,
        now: 11,
    });
    let ascii_turn = rooms
        .lead_result(
            serde_json::json!({"agent_ref": rooms.helper, "turn_ref": "helper-ascii-over-64k"}),
        )
        .await
        .expect("history.turn succeeds for >64K ASCII answer");
    let (_, ascii_turn_payload) =
        crate::runtime::state::mcp_tool_content::runtime_tool_content_ordered(ascii_turn, &[]);
    assert_ne!(ascii_turn_payload["chariox_truncated"], true);
    let ascii_first = &ascii_turn_payload["events"][0];
    let ascii_ref = ascii_first["event_ref"].as_str().unwrap();
    let mut ascii_assembled = ascii_first["text"].as_str().unwrap().to_owned();
    let mut ascii_offset = ascii_first["next_offset"].as_u64().unwrap();
    for _ in 0..8 {
        let page = rooms
            .lead_history_read(serde_json::json!({"event_ref": ascii_ref, "offset": ascii_offset}))
            .await;
        assert!(page.ok);
        let (_, payload) = crate::runtime::state::mcp_tool_content::runtime_tool_content_ordered(
            page.payload,
            &[],
        );
        assert_ne!(payload["chariox_truncated"], true);
        ascii_assembled.push_str(payload["event"]["text"].as_str().unwrap());
        if let Some(next) = payload["next_offset"].as_u64() {
            ascii_offset = next;
        } else {
            assert_eq!(payload["event"]["truncated"], false);
            break;
        }
    }
    assert_eq!(ascii_assembled.chars().count(), 70_000);
    assert_eq!(ascii_assembled, long_ascii);
}

#[tokio::test]
async fn row2054_history_read_matches_same_owner_enrollment_and_denies_other_owner() {
    let worktrees = [
        crate::test_support::TestWorktree::new("row2054-owner-local"),
        crate::test_support::TestWorktree::new("row2054-owner-enrolled"),
        crate::test_support::TestWorktree::new("row2054-owner-foreign"),
    ];
    let enrolled_owner = "owner-enrolled";
    let foreign_owner = "owner-foreign";
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.relay_url = Some("wss://relay.example.test".into());
    config.relay_token = Some("first".into());
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://relay.example.test".into(),
        kernel_id: Some(config.daemon_id.clone()),
        kernel_credential: Some("enrollment".into()),
        user_id: enrolled_owner.into(),
        token_expires_at_ms: Some(1_000),
        ..Default::default()
    });
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let mut service = crate::app::KernelSessionService::new(&mut app);
    let (local_room, local_agent) = service
        .create_session(worktrees[0].session_request())
        .unwrap();
    let (enrolled_room, enrolled_agent) = service
        .create_session(
            worktrees[1]
                .session_request()
                .with_owner_user_id(enrolled_owner),
        )
        .unwrap();
    let (foreign_room, foreign_agent) = service
        .create_session(
            worktrees[2]
                .session_request()
                .with_owner_user_id(foreign_owner),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // Link enrolled_agent and foreign_agent to local_agent to test local <-> enrolled
    // same_owner equivalence while ensuring distinct owners stay denied even with ancestry.
    runtime
        .owned
        .agent_store
        .set_parent_agent(
            enrolled_agent.id(),
            Some(crate::agent::AgentRef::for_child(
                &local_agent,
                enrolled_room.id(),
            )),
        )
        .unwrap();
    runtime
        .owned
        .agent_store
        .set_parent_agent(
            foreign_agent.id(),
            Some(crate::agent::AgentRef::for_child(
                &local_agent,
                foreign_room.id(),
            )),
        )
        .unwrap();

    let append_answer = |room: &crate::session::RuntimeSession,
                         agent: &crate::agent::AgentInstance,
                         turn: &str,
                         text: &str| {
        let ev = runtime
            .owned
            .operational_history_store
            .append_operational_event(
                HistoryEventKind::ProviderOutput,
                Some(crate::history::HistoryEventRole::Assistant),
                Some(text.into()),
                Default::default(),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(room.id().into()),
                    agent_id: Some(agent.id().into()),
                    turn_id: Some(turn.into()),
                    prompt_id: Some(turn.into()),
                    public_history_owner_user_id: Some(room.owner_user_id().into()),
                    ..Default::default()
                },
            )
            .unwrap();
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: room.owner_user_id().into(),
                room: room.id().into(),
                agent: agent.id().into(),
                prompt: turn.into(),
                run: None,
                now: 1,
            })
            .unwrap();
        ev.event_id
    };

    let enrolled_ref = append_answer(
        &enrolled_room,
        &enrolled_agent,
        "enrolled-turn",
        "from enrolled",
    );
    let local_ref = append_answer(&local_room, &local_agent, "local-turn", "from local");
    let foreign_ref = append_answer(
        &foreign_room,
        &foreign_agent,
        "foreign-turn",
        "from foreign",
    );

    // Direction 1: local room reads enrolled-owner room (helper).
    let read_enrolled = runtime
        .dispatch_meta_runtime_tool_call_for_agent(
            local_room.id(),
            local_agent.id(),
            "chariox.history.read",
            serde_json::json!({"event_ref": enrolled_ref}),
        )
        .await
        .unwrap();
    assert!(
        read_enrolled.ok,
        "local -> enrolled same_owner read must succeed: {read_enrolled:?}"
    );
    assert_eq!(read_enrolled.payload["event"]["text"], "from enrolled");

    // Direction 2: enrolled-owner room reads local room (told answer).
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(occurrence(
            enrolled_room.id(),
            enrolled_agent.id(),
            local_agent.id(),
            "told-local-turn",
            "source_completed",
            serde_json::json!({"public_answer": {
                "agent_id": local_agent.id(),
                "prompt_id": "local-turn",
                "excerpt": "from local",
            }}),
        )))
        .unwrap();
    let read_local = runtime
        .dispatch_meta_runtime_tool_call_for_agent(
            enrolled_room.id(),
            enrolled_agent.id(),
            "chariox.history.read",
            serde_json::json!({"event_ref": local_ref}),
        )
        .await
        .unwrap();
    assert!(
        read_local.ok,
        "enrolled -> local same_owner read must succeed: {read_local:?}"
    );
    assert_eq!(read_local.payload["event"]["text"], "from local");

    // Distinct owner stays denied even when parent_agent_id is set.
    let read_foreign = runtime
        .dispatch_meta_runtime_tool_call_for_agent(
            local_room.id(),
            local_agent.id(),
            "chariox.history.read",
            serde_json::json!({"event_ref": foreign_ref}),
        )
        .await
        .unwrap();
    assert!(!read_foreign.ok, "distinct owner must be denied");
    let guessed = runtime
        .dispatch_meta_runtime_tool_call_for_agent(
            local_room.id(),
            local_agent.id(),
            "chariox.history.read",
            serde_json::json!({"event_ref": "evt_guessed"}),
        )
        .await
        .unwrap();
    assert_eq!(read_foreign.payload, guessed.payload);
}

#[tokio::test]
async fn row2054_history_turn_handles_many_events_and_oversized_metadata() {
    let rooms = rooms("row2054-many-events").await;
    // 1. 40 events in one turn with large text: budgeted in one pass within 64 KiB MCP limit,
    //    each trimmed event has next_offset and continues cleanly via chariox.history.read.
    let chunk = "界🚀text ".repeat(400);
    for i in 0..40 {
        rooms.record(
            &rooms.helper,
            "many-text-turn",
            HistoryEventKind::ProviderOutput,
            &format!("item-{i:02}:{chunk}"),
        );
    }
    let many_turn = rooms
        .lead_result(serde_json::json!({"agent_ref": rooms.helper, "turn_ref": "many-text-turn"}))
        .await
        .expect("many-event turn fits within 64 KiB MCP limit");
    let (_, many_payload) =
        crate::runtime::state::mcp_tool_content::runtime_tool_content_ordered(many_turn, &[]);
    assert_ne!(many_payload["chariox_truncated"], true);
    let many_events = many_payload["events"].as_array().unwrap();
    assert_eq!(many_events.len(), 40);
    let trimmed = many_events
        .iter()
        .find(|ev| ev["next_offset"].is_u64())
        .expect("at least one event is trimmed to fit 64 KiB");
    let mut joined = trimmed["text"].as_str().unwrap().to_owned();
    let rest = rooms
        .lead_history_read(serde_json::json!({
            "event_ref": trimmed["event_ref"].as_str().unwrap(),
            "offset": trimmed["next_offset"].as_u64().unwrap(),
        }))
        .await;
    assert!(rest.ok);
    joined.push_str(rest.payload["event"]["text"].as_str().unwrap());
    assert!(joined.ends_with(&chunk));

    // 2. 200 events with long turn_id so metadata alone exceeds 64 KiB: returns explicit
    //    smaller-limit error rather than letting MCP replace it with a preview.
    let long_turn = "t".repeat(220);
    for i in 0..200 {
        rooms.record(
            &rooms.helper,
            &long_turn,
            HistoryEventKind::ProviderOutput,
            &format!("m{i}"),
        );
    }
    let oversized = rooms
        .runtime
        .dispatch_meta_runtime_tool_call_for_agent(
            &rooms.home,
            &rooms.lead,
            "chariox.history.turn",
            serde_json::json!({"agent_ref": rooms.helper, "turn_ref": long_turn, "limit": 200}),
        )
        .await
        .unwrap();
    assert!(!oversized.ok);
    let (_, oversized_payload) =
        crate::runtime::state::mcp_tool_content::runtime_tool_content_ordered(
            oversized.payload,
            &[],
        );
    assert_ne!(oversized_payload["chariox_truncated"], true);
    assert!(
        oversized_payload["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("smaller limit")),
        "expected smaller-limit guidance: {oversized_payload}"
    );
}

#[tokio::test]
async fn row2054_history_read_refuses_other_turn_other_agent_and_guest() {
    let rooms = rooms("row2054-read-refusals").await;
    let guessed = rooms
        .lead_history_read(serde_json::json!({"event_ref": "evt_guessed"}))
        .await;
    assert!(!guessed.ok);

    // 1. Other agent: lane is neither started by nor has answered lead yet.
    let lane_turn_ref =
        rooms.event_id_of(&rooms.lane, "lane-turn", HistoryEventKind::ProviderOutput);
    let other_agent = rooms
        .lead_history_read(serde_json::json!({"event_ref": lane_turn_ref}))
        .await;
    assert!(
        !other_agent.ok,
        "unrelated agent in another Room must be refused"
    );
    assert_eq!(other_agent.payload, guessed.payload);

    // 2. Other turn: after lead is told lane-turn, lane-turn is readable, later-turn is not.
    rooms.tell_lead(&rooms.lane, "lane-turn");
    rooms.record(
        &rooms.lane,
        "later-turn",
        HistoryEventKind::ProviderOutput,
        "not for the lead",
    );
    rooms.apply(Operation::Begin {
        owner: "local".into(),
        room: rooms.other.clone(),
        agent: rooms.lane.clone(),
        prompt: "later-turn".into(),
        run: None,
        now: 2,
    });
    let told_ok = rooms
        .lead_history_read(serde_json::json!({"event_ref": lane_turn_ref}))
        .await;
    assert!(told_ok.ok);
    assert_eq!(told_ok.payload["event"]["text"], "the whole answer");

    let later_turn_ref =
        rooms.event_id_of(&rooms.lane, "later-turn", HistoryEventKind::ProviderOutput);
    let other_turn = rooms
        .lead_history_read(serde_json::json!({"event_ref": later_turn_ref}))
        .await;
    assert!(!other_turn.ok, "untold turn of asked agent must be refused");
    assert_eq!(other_turn.payload, guessed.payload);

    // Explicit foreign session_id remains denied (caller-room limit).
    let explicit_room = rooms
        .runtime
        .dispatch_meta_runtime_tool_call_for_agent(
            &rooms.home,
            &rooms.lead,
            "chariox.history.read",
            serde_json::json!({"event_ref": lane_turn_ref, "session_id": rooms.other}),
        )
        .await;
    assert!(
        explicit_room.is_err(),
        "explicit cross-room session_id must stay denied: {explicit_room:?}"
    );

    // 3. Guest: running a guest turn on lead denies reading both helper and told lane answers.
    let helper_turn_ref = rooms.event_id_of(
        &rooms.helper,
        "helper-turn",
        HistoryEventKind::ProviderOutput,
    );
    assert!(
        rooms
            .lead_history_read(serde_json::json!({"event_ref": helper_turn_ref}))
            .await
            .ok
    );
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
    for event_ref in [&helper_turn_ref, &lane_turn_ref] {
        let guest_read = rooms
            .lead_history_read(serde_json::json!({"event_ref": event_ref}))
            .await;
        assert!(
            !guest_read.ok,
            "guest turn must read no other Room: {event_ref}"
        );
        assert_eq!(guest_read.payload, guessed.payload);
    }
}
