//! Row 1029 B5 through the kernel's entry points: the person hands a call to a Room agent (a `Call` request or the
//! ringing card), the agent talks with its `chariox.call.*` tools (its own MCP token), and the person reads the
//! summary notice, the transcript and the audit row. Cells 3, 9, 10 and 16.
use std::time::{Duration, Instant};

use crate::calls::agent_call::{DISCLOSURE_INCOMING, DISCLOSURE_OUTGOING};
use crate::calls::watcher::ModemSignal;
use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    CallCommand, CallHandler, CallHandlerChoice, CallRequest, CallResult, CallSnapshot, CallState,
    GetPersonInboxRequest, LocalDaemonRequest, LocalDaemonResponse, PersonInboxCardBody,
    RespondToInteractionRequest,
};
use crate::session::RuntimeInteraction;

struct Rig {
    harness: LocalRouterTestHarness,
    _worktree: crate::test_support::TestWorktree,
    session_id: String,
    agent_id: String,
    token: String,
}

impl Rig {
    fn new(name: &str) -> Self {
        let worktree = crate::test_support::TestWorktree::new(name);
        let harness = LocalRouterTestHarness::new();
        let LocalDaemonResponse::SessionCreated { session, .. } = harness
            .dispatch(LocalDaemonRequest::CreateSession(
                worktree.session_request(),
            ))
            .unwrap()
        else {
            panic!("session")
        };
        let agent = harness.spawn_workflow_test_agent(session.id(), "phone-agent");
        harness.launch_workflow_test_provider(session.id(), agent.id());
        let token = harness.with_app(|app| {
            app.providers()
                .get_run_for_agent(session.id(), agent.id())
                .unwrap()
                .runtime_mcp_auth_token()
                .unwrap()
                .to_string()
        });
        let rig = Self {
            harness,
            _worktree: worktree,
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            token,
        };
        rig.signal(ModemSignal::Modems);
        rig
    }

    fn signal(&self, signal: ModemSignal) {
        let state = self.harness.runtime_state();
        self.harness
            .block_on_test_task(async move { state.reconcile_calls(signal).await });
    }

    fn call(&self, command: CallCommand) -> CallResult {
        match self
            .harness
            .dispatch(LocalDaemonRequest::Call(CallRequest { command }))
            .expect("call request")
        {
            LocalDaemonResponse::Call { result } => result,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn open_calls(&self) -> Vec<CallSnapshot> {
        match self.call(CallCommand::Status) {
            CallResult::Status { status } => status
                .open_calls
                .into_iter()
                .map(|open| open.call)
                .collect(),
            other => panic!("unexpected {other:?}"),
        }
    }

    fn ring(&self, number: &str) -> CallSnapshot {
        let (modem, _) = self.harness.runtime_state().calls().test_parts();
        modem.simulate_incoming_call("0", number).unwrap();
        self.signal(ModemSignal::Calls);
        self.open_calls()
            .into_iter()
            .find(|call| call.number.as_deref() == Some(number))
            .expect("ringing")
    }

    /// Calls one of the agent's tools in the background, as the agent does while the call goes on.
    fn tool(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> tokio::task::JoinHandle<Result<serde_json::Value, String>> {
        let state = self.harness.runtime_state();
        let (token, name) = (self.token.clone(), name.to_string());
        self.harness.spawn_test_task(async move {
            state
                .dispatch_authenticated_runtime_tool_call(&token, &name, arguments)
                .await
                .map(|result| result.payload)
                .map_err(|error| error.to_string())
        })
    }

    fn finish(
        &self,
        task: tokio::task::JoinHandle<Result<serde_json::Value, String>>,
    ) -> Result<serde_json::Value, String> {
        self.harness.block_on_test_task(async move {
            tokio::time::timeout(Duration::from_secs(30), task)
                .await
                .expect("the tool returns")
                .expect("the tool task joins")
        })
    }

    fn tool_names(&self) -> Vec<String> {
        let state = self.harness.runtime_state();
        let token = self.token.clone();
        self.harness.block_on_test_task(async move {
            state
                .runtime_tool_specs_for_auth_token(&token)
                .into_iter()
                .map(|spec| spec.name)
                .collect()
        })
    }

    fn until(&self, what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.harness
                .block_on_test_task(async { tokio::time::sleep(Duration::from_millis(10)).await });
        }
    }

    fn spoken(&self) -> Vec<String> {
        self.harness.runtime_state().calls().test_voice().spoken()
    }

    fn card(&self, card_type: &str) -> Option<(String, RuntimeInteraction)> {
        let LocalDaemonResponse::PersonInbox { cards, .. } = self
            .harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
            .unwrap()
        else {
            panic!("inbox");
        };
        cards.into_iter().find_map(|card| match card.body {
            PersonInboxCardBody::NeedsYou { interaction }
                if interaction.card_type() == card_type =>
            {
                Some((card.session_id, *interaction))
            }
            _ => None,
        })
    }

    fn answer_card(&self, card_type: &str, choice: &str) {
        self.answer_card_with(card_type, choice, None);
    }

    fn answer_card_with(&self, card_type: &str, choice: &str, reply: Option<&str>) {
        self.respond(card_type, choice, reply, false)
            .expect("card answer");
    }

    /// Answers a card on the phone, or on a client on another machine.
    fn respond(
        &self,
        card_type: &str,
        choice: &str,
        reply: Option<&str>,
        elsewhere: bool,
    ) -> Result<LocalDaemonResponse, crate::error::DaemonError> {
        self.until(card_type, || self.card(card_type).is_some());
        let (scope, card) = self.card(card_type).unwrap();
        let request = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: scope,
            interaction_id: card.id().into(),
            choice_id: choice.into(),
            custom_reply: reply.map(str::to_string),
            passkey: None,
            passkey_remember_minutes: None,
        });
        if elsewhere {
            self.harness.dispatch_from_another_machine(request)
        } else {
            self.harness.dispatch(request)
        }
    }

    /// The person writes to the agent in its Room, as from the prompt bar.
    fn person_prompt(&self, text: &str) -> String {
        let LocalDaemonResponse::SessionAttached { attachment } = self
            .harness
            .dispatch(LocalDaemonRequest::AttachToSession(
                crate::local::AttachToSessionRequest {
                    session_id: self.session_id.clone(),
                    client_id: format!("prompt-bar-{}", rand::random::<u32>()),
                    capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
                },
            ))
            .unwrap()
        else {
            panic!("attached");
        };
        let LocalDaemonResponse::PromptSubmitted { outcome, .. } = self
            .harness
            .dispatch(LocalDaemonRequest::SubmitPrompt(
                crate::local::SubmitPromptRequest {
                    session_id: self.session_id.clone(),
                    attachment_id: attachment.id().to_string(),
                    target_agent_id: Some(self.agent_id.clone()),
                    prompt: text.into(),
                    attachments: Vec::new(),
                },
            ))
            .unwrap()
        else {
            panic!("prompt");
        };
        let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("the idle agent starts the prompt: {outcome:?}");
        };
        self.harness
            .wait_for_prompt_delivery(&self.session_id, &self.agent_id, prompt.id());
        prompt.id().to_string()
    }

    fn notices(&self) -> Vec<(String, Option<String>)> {
        let LocalDaemonResponse::PersonInbox { cards, .. } = self
            .harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
            .unwrap()
        else {
            panic!("inbox");
        };
        cards
            .into_iter()
            .filter_map(|card| match card.body {
                PersonInboxCardBody::Notice(notice) => Some((notice.title, notice.body)),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn cell_3_incoming_call_agent_answers_speaks_hears_hangs_up_and_the_person_reads_the_summary() {
    let rig = Rig::new("call-agent-e2e");
    assert!(rig
        .tool_names()
        .iter()
        .any(|name| name == "chariox.call.status"));
    assert!(
        !rig.tool_names()
            .iter()
            .any(|name| name == "chariox.call.speak"),
        "not on a call yet"
    );
    let ringing = rig.ring("+491701234567");

    let CallResult::Call { call, .. } = rig.call(CallCommand::Answer {
        call_id: ringing.call_id.clone(),
        handler: CallHandlerChoice::Agent {
            session_id: rig.session_id.clone(),
            agent_id: Some(rig.agent_id.clone()),
            instruction: "Take a message.".into(),
        },
    }) else {
        panic!("answered");
    };
    assert!(
        matches!(call.handler, CallHandler::Agent { ref agent_id, .. } if *agent_id == rig.agent_id)
    );
    rig.until("the disclosure", || {
        rig.spoken().first().map(String::as_str) == Some(DISCLOSURE_INCOMING)
    });
    assert!(
        rig.tool_names()
            .iter()
            .any(|name| name == "chariox.call.speak"),
        "the bound agent's tools"
    );

    let speak = rig.tool(
        "chariox.call.speak",
        serde_json::json!({"text": "Who is calling, please?"}),
    );
    rig.until("the agent's question", || {
        rig.spoken()
            .iter()
            .any(|said| said.contains("Who is calling"))
    });
    rig.until("the agent to finish", || {
        !rig.harness
            .runtime_state()
            .calls()
            .conversation(&call.call_id)
            .unwrap()
            .is_agent_speaking()
    });
    rig.harness
        .runtime_state()
        .calls()
        .test_voice()
        .caller_says("Anna here, the dentist moved my appointment to Friday at ten.");
    let heard = rig.finish(speak).unwrap();
    assert_eq!(heard["event"], "reply");
    assert_eq!(
        heard["heard"],
        "Anna here, the dentist moved my appointment to Friday at ten."
    );

    let note = rig.tool(
        "chariox.call.note",
        serde_json::json!({"text": "Appointment now Friday 10:00"}),
    );
    rig.finish(note).unwrap();
    let hang_up = rig.tool(
        "chariox.call.hang_up",
        serde_json::json!({"farewell": "Thank you, goodbye.", "summary": "Anna: the dentist moved the appointment to Friday 10:00."}),
    );
    let ended = rig.finish(hang_up).unwrap();
    assert_eq!(ended["event"], "ended");

    assert!(rig.spoken().iter().any(|said| said.contains("goodbye")));
    assert!(rig.open_calls().is_empty());
    let notices = rig.notices();
    assert!(
        notices
            .iter()
            .any(|(title, body)| title.starts_with("Call with +491701234567")
                && body.as_deref()
                    == Some("Anna: the dentist moved the appointment to Friday 10:00.")),
        "{notices:?}"
    );
    let CallResult::History { calls } = rig.call(CallCommand::History {
        before_ms: None,
        limit: 5,
    }) else {
        panic!("history");
    };
    let row = &calls[0];
    assert_eq!(
        row.audit.summary.as_deref(),
        Some("Anna: the dentist moved the appointment to Friday 10:00.")
    );
    for tool in [
        "chariox.call.speak",
        "chariox.call.note",
        "chariox.call.hang_up",
    ] {
        assert!(
            row.audit.tools_used.iter().any(|used| used == tool),
            "{tool} in {:?}",
            row.audit.tools_used
        );
    }
    assert!(row.audit.disclosure_played);
    assert!(!row.audit.audio_kept);
    let CallResult::Call { lines, .. } = rig.call(CallCommand::Read {
        call_id: call.call_id.clone(),
        after_seq: 0,
    }) else {
        panic!("read");
    };
    assert!(
        lines.iter().any(|line| line.text.contains("Friday at ten")),
        "{lines:?}"
    );
    assert!(lines
        .iter()
        .any(|line| line.text == "Appointment now Friday 10:00"));
    assert!(
        !rig.tool_names()
            .iter()
            .any(|name| name == "chariox.call.speak"),
        "the call is over"
    );
}

#[test]
fn agent_answers_on_the_ringing_card_hands_the_call_to_the_phones_agent_with_the_chip_line() {
    let rig = Rig::new("call-agent-card");
    rig.call(CallCommand::SetPolicy {
        policy: crate::calls::CallPolicy {
            default_agent: Some(crate::calls::CallDefaultAgent {
                session_id: rig.session_id.clone(),
                agent_id: rig.agent_id.clone(),
            }),
            ..crate::calls::CallPolicy::default()
        },
    });
    let ringing = rig.ring("+491701234567");

    rig.answer_card_with("incoming_call", "agent_answers", Some("Take a message"));

    rig.until("the agent's call", || {
        rig.open_calls()
            .first()
            .is_some_and(|call| matches!(call.handler, CallHandler::Agent { .. }))
    });
    let call = rig.open_calls().remove(0);
    assert_eq!(call.call_id, ringing.call_id);
    assert!(
        matches!(call.handler, CallHandler::Agent { ref instruction, .. } if instruction.contains("Take a message"))
    );
    rig.until("the opening line", || {
        rig.spoken()
            .iter()
            .any(|said| said.contains("Can I take a message?"))
    });
    assert_eq!(rig.spoken()[0], DISCLOSURE_INCOMING);
}

#[test]
fn cell_9_the_agent_hands_over_and_the_person_takes_the_call_or_declines() {
    let rig = Rig::new("call-agent-hand-over");
    let ringing = rig.ring("+491701234567");
    rig.call(CallCommand::Answer {
        call_id: ringing.call_id.clone(),
        handler: CallHandlerChoice::Agent {
            session_id: rig.session_id.clone(),
            agent_id: None,
            instruction: "Take a message.".into(),
        },
    });

    let declined = rig.tool(
        "chariox.call.hand_over",
        serde_json::json!({"reason": "The caller asks for the person."}),
    );
    let refused = rig
        .respond("call_hand_over", "take_over", None, true)
        .unwrap_err();
    assert!(
        refused.to_string().contains("on the phone itself"),
        "{refused}"
    );
    assert!(
        rig.card("call_hand_over").is_some(),
        "the card stays open for the phone"
    );
    assert!(
        matches!(rig.open_calls()[0].handler, CallHandler::Agent { .. }),
        "the call stays with the agent"
    );
    rig.respond("call_hand_over", "decline", None, true)
        .expect("decline works from any client");
    assert_eq!(rig.finish(declined).unwrap()["outcome"], "declined");

    let accepted = rig.tool(
        "chariox.call.hand_over",
        serde_json::json!({"reason": "The caller insists."}),
    );
    rig.answer_card("call_hand_over", "take_over");
    assert_eq!(rig.finish(accepted).unwrap()["outcome"], "accepted");
    let call = rig.open_calls().remove(0);
    assert_eq!(call.handler, CallHandler::Person);
    assert_eq!(call.state, CallState::Active);
    let speak = rig.tool("chariox.call.speak", serde_json::json!({"text": "Hello?"}));
    assert_eq!(rig.finish(speak).unwrap()["event"], "person_took_over");
}

#[test]
fn cell_10_and_16_the_agent_places_a_call_without_confirmation_and_never_an_emergency_call() {
    let rig = Rig::new("call-agent-place");
    let emergency = rig.tool(
        "chariox.call.place",
        serde_json::json!({"number": "112", "goal": "help"}),
    );
    let refused = rig.finish(emergency).unwrap();
    assert_eq!(refused["event"], "emergency_number");
    assert!(rig.open_calls().is_empty());

    let place = rig.tool(
        "chariox.call.place",
        serde_json::json!({"number": "+49 30 1234567", "goal": "Ask for the opening hours."}),
    );
    let dialing = rig.finish(place).unwrap();
    assert_eq!(dialing["event"], "dialing");
    let call_id = dialing["call"]["call_id"].as_str().unwrap().to_string();
    assert_eq!(rig.harness.runtime_state().calls().test_voice().opened(), 0);

    let (modem, _) = rig.harness.runtime_state().calls().test_parts();
    let dialled = harness_calls(&rig, &modem);
    modem.remote_answer("0", &dialled).unwrap();
    rig.signal(ModemSignal::Calls);

    rig.until("the disclosure", || {
        rig.spoken().first().map(String::as_str) == Some(DISCLOSURE_OUTGOING)
    });
    let call = rig
        .open_calls()
        .into_iter()
        .find(|call| call.call_id == call_id)
        .unwrap();
    assert_eq!(call.state, CallState::Active);
    assert!(call.audit.disclosure_played);
}

fn harness_calls(rig: &Rig, modem: &std::sync::Arc<crate::calls::MockModemBackend>) -> String {
    rig.harness
        .block_on_test_task(crate::calls::ModemBackend::list_calls(modem.as_ref(), "0"))
        .unwrap()
        .remove(0)
        .id
}

#[test]
fn agent_answers_without_words_screens_the_call() {
    let rig = Rig::new("call-agent-card-screen");
    rig.call(CallCommand::SetPolicy {
        policy: crate::calls::CallPolicy {
            default_agent: Some(crate::calls::CallDefaultAgent {
                session_id: rig.session_id.clone(),
                agent_id: rig.agent_id.clone(),
            }),
            ..crate::calls::CallPolicy::default()
        },
    });
    rig.ring("+491709999999");

    rig.answer_card("incoming_call", "agent_answers");

    rig.until("the screening line", || {
        rig.spoken()
            .iter()
            .any(|said| said.contains("Who is calling"))
    });
    let call = rig.open_calls().remove(0);
    assert!(
        matches!(call.handler, CallHandler::Agent { ref instruction, .. } if instruction.starts_with("Screen the call"))
    );
}

#[test]
fn cell_11_the_agent_answers_only_when_the_person_asked_while_the_call_rang() {
    let rig = Rig::new("call-agent-prompt-bar");
    let first = rig.ring("+491701234567");
    let unasked = rig.tool(
        "chariox.call.answer",
        serde_json::json!({"call_id": first.call_id, "instruction": "Take a message."}),
    );
    let refused = rig.finish(unasked).unwrap_err();
    assert!(refused.contains("asked you to while it rang"), "{refused}");

    rig.person_prompt("Answer the call and take a message.");
    let asked = rig.tool(
        "chariox.call.answer",
        serde_json::json!({"call_id": first.call_id, "instruction": "Take a message."}),
    );
    assert_eq!(rig.finish(asked).unwrap()["event"], "answered");
    rig.until("the disclosure", || {
        rig.spoken().first().map(String::as_str) == Some(DISCLOSURE_INCOMING)
    });

    // The same prompt is older than a call that rings later: it is not the person's word for that one.
    rig.harness
        .block_on_test_task(async { tokio::time::sleep(Duration::from_millis(5)).await });
    let second = rig.ring("+491707654321");
    let stale = rig.tool(
        "chariox.call.answer",
        serde_json::json!({"call_id": second.call_id, "instruction": "Take a message."}),
    );
    let refused = rig.finish(stale).unwrap_err();
    assert!(refused.contains("asked you to while it rang"), "{refused}");
}

#[test]
fn a_busy_agent_is_not_handed_a_call_and_the_call_keeps_ringing() {
    let rig = Rig::new("call-agent-busy");
    rig.call(CallCommand::SetPolicy {
        policy: crate::calls::CallPolicy {
            default_agent: Some(crate::calls::CallDefaultAgent {
                session_id: rig.session_id.clone(),
                agent_id: rig.agent_id.clone(),
            }),
            ..crate::calls::CallPolicy::default()
        },
    });
    rig.person_prompt("Refactor the parser.");
    let ringing = rig.ring("+491701234567");

    let error = rig
        .harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: CallCommand::Answer {
                call_id: ringing.call_id.clone(),
                handler: CallHandlerChoice::Agent {
                    session_id: rig.session_id.clone(),
                    agent_id: Some(rig.agent_id.clone()),
                    instruction: "Take a message.".into(),
                },
            },
        }))
        .unwrap_err();
    assert!(
        error.to_string().contains("working on something else"),
        "{error}"
    );
    assert_eq!(rig.open_calls()[0].state, CallState::RingingIn);

    rig.answer_card_with("incoming_call", "agent_answers", Some("Take a message"));
    rig.until("the plain state", || {
        rig.open_calls()
            .first()
            .is_some_and(|call| call.agent_unavailable.is_some())
    });
    let call = rig.open_calls().remove(0);
    assert_eq!(call.state, CallState::RingingIn);
    assert_eq!(
        call.agent_unavailable.as_deref(),
        Some("the agent is busy with other work")
    );
    assert!(rig.spoken().is_empty(), "nothing was said to the caller");
    rig.until("the card again", || rig.card("incoming_call").is_some());
}

#[test]
fn a_summary_sent_right_after_the_voice_stopped_lands_on_the_ended_record() {
    let rig = Rig::new("call-agent-teardown");
    let ringing = rig.ring("+491701234567");
    rig.call(CallCommand::Answer {
        call_id: ringing.call_id.clone(),
        handler: CallHandlerChoice::Agent {
            session_id: rig.session_id.clone(),
            agent_id: Some(rig.agent_id.clone()),
            instruction: "Take a message.".into(),
        },
    });
    rig.until("the disclosure", || {
        rig.spoken().first().map(String::as_str) == Some(DISCLOSURE_INCOMING)
    });
    // Giving the call's audio back is slow (a slow mixer): the kernel's teardown is still running when the
    // agent learns that its voice stopped.
    let (_, loopback) = rig.harness.runtime_state().calls().test_parts();
    loopback.delay_stops(Duration::from_millis(500));
    let speak = rig.tool("chariox.call.speak", serde_json::json!({"text": "Hello?"}));

    rig.harness.runtime_state().calls().test_voice().close();

    assert_eq!(rig.finish(speak).unwrap()["event"], "ended");
    let hang_up = rig.tool(
        "chariox.call.hang_up",
        serde_json::json!({"summary": "The line went silent before the caller left a message."}),
    );
    let ended = rig.finish(hang_up).unwrap();
    assert_eq!(
        ended["call"]["state"],
        serde_json::json!({"phase": "ended", "reason": "voice_stopped"})
    );
    assert_eq!(
        ended["call"]["audit"]["summary"],
        "The line went silent before the caller left a message."
    );
    // A later publish does not overwrite the summary with the bare ended record.
    rig.signal(ModemSignal::Calls);
    let CallResult::History { calls } = rig.call(CallCommand::History {
        before_ms: None,
        limit: 5,
    }) else {
        panic!("history");
    };
    assert_eq!(calls[0].call_id, ringing.call_id);
    assert_eq!(
        calls[0].state,
        CallState::Ended {
            reason: crate::local::CallEndReason::VoiceStopped
        }
    );
    assert_eq!(
        calls[0].audit.summary.as_deref(),
        Some("The line went silent before the caller left a message.")
    );
    assert!(rig.open_calls().is_empty());
}
