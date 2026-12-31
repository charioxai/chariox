use super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt;
use super::*;
use crate::durable_state::agent_lifecycle::Operation;
use crate::history::{HistoryEventTurnContext, SessionHistoryEntry};
use crate::local::{AgentTriggerInvocation, InvokeAgentTriggerRequest};
use crate::session::{AgentTriggerBusyPolicy, AgentTriggerOutcome};
use crate::terminal::TerminalOutputKind;

const INSTRUCTION: &str = "OWNER-INSTRUCTION decide politely";

pub(in crate::runtime::state) struct Desk {
    _root: crate::test_support::TestWorktree,
    pub(in crate::runtime::state) runtime: KernelRuntimeState,
    pub(in crate::runtime::state) session: String,
    pub(in crate::runtime::state) agent: String,
    pub(in crate::runtime::state) trigger: String,
    /// The owner's own turn, running while the visitors write.
    owner_prompt: String,
    run: String,
    /// Which agent got a visitor's request.
    answering: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl Desk {
    pub(in crate::runtime::state) async fn open(policy: AgentTriggerBusyPolicy) -> Self {
        let (root, runtime, session, agent, _, owner_prompt, run) =
            runtime_with_active_prompt().await;
        super::super::agent_trigger_visitor_agents::OWN_AGENT_ROOMS
            .lock()
            .unwrap()
            .insert(session.clone());
        // A visitor's agent is started like the trigger's: with the stand-in, which says nothing.
        runtime
            .owned
            .agent_store
            .set_agent_runtime_profile(
                &agent,
                "dev-stub",
                Some("native-tui-idle".into()),
                None,
                Default::default(),
            )
            .unwrap();
        let trigger = new_trigger(&runtime, &session, &agent, 32140, policy);
        Self {
            _root: root,
            runtime,
            session,
            agent,
            trigger,
            owner_prompt,
            run,
            answering: Default::default(),
        }
    }

    pub(in crate::runtime::state) fn agent_of(&self, prompt: &str) -> String {
        let answering = self.answering.lock().unwrap();
        let request = prompt.rsplit(':').next().unwrap_or(prompt);
        answering.get(request).unwrap_or(&self.agent).clone()
    }

    fn note_agent(&self, prompt: &str) {
        let owned = &self.runtime.owned;
        let session = owned.session_snapshot(&self.session).unwrap();
        let holder = owned
            .agent_store
            .get_session_agents(&self.session)
            .into_iter()
            .find(|agent| {
                let (active, queued) = owned.prompt_state_owner.state_parts(&session, agent.id());
                active
                    .iter()
                    .chain(queued.iter())
                    .any(|item| item.id() == prompt)
            });
        if let Some(agent) = holder {
            self.answering
                .lock()
                .unwrap()
                .insert(prompt.into(), agent.id().into());
        }
    }

    pub(in crate::runtime::state) fn visitor(&self, value: Option<&str>) -> String {
        let LocalDaemonResponse::AgentTriggerVisitorOpened { visitor } = self
            .runtime
            .open_agent_trigger_visitor(
                crate::local::OpenAgentTriggerVisitorRequest {
                    session_id: self.session.clone(),
                    trigger_id: self.trigger.clone(),
                    visitor: value.map(str::to_string),
                },
                "local",
            )
            .unwrap()
        else {
            panic!("a visitor is opened")
        };
        visitor
    }

    pub(in crate::runtime::state) async fn send(
        &self,
        visitor: Option<&str>,
        text: &str,
    ) -> (String, AgentTriggerOutcome, String) {
        let LocalDaemonResponse::AgentTriggerInvoked {
            invocation:
                AgentTriggerInvocation::Accepted {
                    prompt_id,
                    outcome,
                    visitor,
                },
        } = self
            .runtime
            .invoke_agent_trigger(
                InvokeAgentTriggerRequest {
                    session_id: self.session.clone(),
                    trigger_id: self.trigger.clone(),
                    input: serde_json::json!({ "prompt": text }),
                    http: None,
                    visitor: visitor.map(str::to_string),
                },
                "local",
            )
            .await
            .unwrap()
        else {
            panic!("the request is accepted")
        };
        self.note_agent(&prompt_id);
        (prompt_id, outcome, visitor)
    }

    pub(in crate::runtime::state) async fn page(
        &self,
        visitor: Option<&str>,
        before: Option<u64>,
    ) -> AgentTriggerVisitorPage {
        let LocalDaemonResponse::AgentTriggerTranscript { page } = self
            .runtime
            .read_agent_trigger_transcript(
                crate::local::ReadAgentTriggerTranscriptRequest {
                    session_id: self.session.clone(),
                    trigger_id: self.trigger.clone(),
                    visitor: visitor.map(str::to_string),
                    before,
                },
                "local",
            )
            .await
            .unwrap()
        else {
            panic!("the page is read")
        };
        page
    }

    async fn reply(&self, visitor: &str, prompt: &str) -> Result<AgentTriggerReply, DaemonError> {
        self.runtime
            .read_agent_trigger_reply(
                crate::local::ReadAgentTriggerReplyRequest {
                    session_id: self.session.clone(),
                    trigger_id: self.trigger.clone(),
                    prompt_id: prompt.into(),
                    visitor: visitor.into(),
                },
                "local",
            )
            .await
            .map(|response| match response {
                LocalDaemonResponse::AgentTriggerReplyRead { reply } => reply,
                other => panic!("{other:?}"),
            })
    }

    fn write(&self, entry: SessionHistoryEntry, prompt: &str) {
        self.runtime
            .owned
            .operational_history_store
            .append_transcript(
                &entry,
                HistoryEventTurnContext {
                    session_id: Some(self.session.clone()),
                    agent_id: Some(self.agent_of(prompt)),
                    prompt_id: Some(prompt.into()),
                    provider_run_id: Some(self.run.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    fn message(&self, key: String, turn: &str, text: &str) {
        let mut entry = SessionHistoryEntry::user_prompt(
            &self.session,
            "attachment",
            &self.agent_of(turn),
            text,
        );
        entry.merge_key = Some(key);
        self.write(entry, turn);
    }

    fn output(&self, kind: TerminalOutputKind, turn: &str, key: &str, text: &str) {
        self.write(
            SessionHistoryEntry::provider_output(
                &self.session,
                &self.run,
                Some(&self.agent_of(turn)),
                kind,
                Some(key.into()),
                text,
            ),
            turn,
        );
    }

    /// A row the history observer takes from the provider's own transcript while `turn` runs.
    fn imported(
        &self,
        kind: crate::history::SessionHistoryEntryKind,
        turn: &str,
        item: &str,
        text: &str,
    ) {
        self.write(
            SessionHistoryEntry::external_provider_observed(
                &self.session,
                Some(&self.run),
                &self.agent_of(turn),
                kind,
                text,
                "claude",
                "thread",
                Some(item.into()),
                None,
            ),
            turn,
        );
    }

    /// The turn of `prompt` as the agent writes it: a thought, a tool call, then `text`.
    pub(in crate::runtime::state) fn turn(&self, prompt: &str, text: &str) {
        self.message(
            format!("prompt:{prompt}"),
            prompt,
            &format!("{INSTRUCTION} {prompt}"),
        );
        self.output(
            TerminalOutputKind::ProviderReasoning,
            prompt,
            &format!("thought-{prompt}"),
            "PRIVATE-THOUGHT about the owner's instruction",
        );
        self.output(
            TerminalOutputKind::ProviderTool,
            prompt,
            &format!("tool-{prompt}"),
            "PRIVATE-TOOL read notes.txt",
        );
        self.output(
            TerminalOutputKind::ProviderOutput,
            prompt,
            &format!("answer-{prompt}"),
            text,
        );
    }

    /// The turn of `prompt` starts: it leaves the queue, as it does when it is dispatched.
    pub(in crate::runtime::state) fn begin(&self, prompt: &str) {
        let session = self.runtime.owned.session_snapshot(&self.session).unwrap();
        let prompts = &self.runtime.owned.prompt_state_owner;
        let _ = prompts.remove_queued_prompt(&session, &self.agent_of(prompt), prompt);
        let owner = session.owner_user_id().to_string();
        self.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner,
                room: self.session.clone(),
                agent: self.agent_of(prompt),
                prompt: prompt.into(),
                run: Some(self.run.clone()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }

    /// Other work fills the agent's queue, up to its limit.
    fn fill_queue(&self, agent: &str) {
        let prompts = &self.runtime.owned.prompt_state_owner;
        let session = self.runtime.owned.session_snapshot(&self.session).unwrap();
        for number in 0..=crate::runtime::prompt_state::PROMPT_QUEUE_LIMIT {
            let other = crate::session::PromptQueueItem::new(
                format!("other-{number}"),
                "attachment-other",
                agent,
                "other work",
                crate::session::PromptStatus::Queued,
            );
            if prompts
                .submit_prepared_prompt(&session, other, true)
                .is_err()
            {
                return;
            }
        }
        panic!("the queue has a limit");
    }

    pub(in crate::runtime::state) fn settle(&self, prompt: &str) {
        self.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Settle {
                room: self.session.clone(),
                agent: self.agent_of(prompt),
                prompt: prompt.into(),
                run: self.run.clone(),
                has_answer: true,
                cancelled: false,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }
}

fn new_trigger(
    runtime: &KernelRuntimeState,
    session: &str,
    agent: &str,
    port: u16,
    policy: AgentTriggerBusyPolicy,
) -> String {
    runtime
        .owned
        .session_store
        .write()
        .create_agent_http_trigger(
            session,
            agent,
            "local",
            std::num::NonZeroU16::new(port).unwrap(),
            crate::session::AgentHttpOptions::from_request(Default::default()).unwrap(),
            policy,
            Some(INSTRUCTION.into()),
        )
        .unwrap()
        .id()
        .to_string()
}

pub(in crate::runtime::state) fn texts(
    page: &AgentTriggerVisitorPage,
) -> Vec<(String, Vec<String>)> {
    page.turns
        .iter()
        .map(|turn| {
            (
                turn.input["prompt"].as_str().unwrap().to_string(),
                turn.answers
                    .iter()
                    .map(|answer| answer.text.clone())
                    .collect(),
            )
        })
        .collect()
}

pub(in crate::runtime::state) fn answered(
    request: &str,
    answers: &[&str],
) -> (String, Vec<String>) {
    (
        request.into(),
        answers.iter().map(|text| text.to_string()).collect(),
    )
}

#[tokio::test]
async fn a_visitor_reads_only_their_own_requests_and_answers() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let (ada, ben) = (desk.visitor(None), desk.visitor(None));
    assert_ne!(ada, ben);
    desk.turn(&desk.owner_prompt, "OWNER-ANSWER");
    let (first, _, kept) = desk.send(Some(&ada), "ada-one").await;
    assert_eq!(kept, ada, "a known visitor keeps their value");
    let (second, ..) = desk.send(Some(&ben), "ben-one").await;
    for (prompt, answer) in [(&first, "for ada"), (&second, "for ben")] {
        desk.begin(prompt);
        desk.turn(prompt, answer);
        desk.settle(prompt);
    }
    let page = desk.page(Some(&ada), None).await;
    assert_eq!(texts(&page), [answered("ada-one", &["for ada"])]);
    assert_eq!(
        texts(&desk.page(Some(&ben), None).await),
        [answered("ben-one", &["for ben"])]
    );
    let sent = serde_json::to_string(&page).unwrap();
    for foreign in ["OWNER", "PRIVATE", "ben", &second, &desk.owner_prompt] {
        assert!(!sent.contains(foreign), "{foreign} in {sent}");
    }
    assert_eq!(
        desk.reply(&ada, &first).await.unwrap(),
        AgentTriggerReply::Completed {
            text: "for ada".into()
        }
    );
    assert!(desk.reply(&ben, &first).await.is_err());
    assert!(desk.reply(&ada, &desk.owner_prompt).await.is_err());
}

#[tokio::test]
async fn a_visitor_is_answered_while_the_owners_turn_runs() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, outcome, _) = desk.send(Some(&ada), "ada-one").await;
    assert_eq!(outcome, AgentTriggerOutcome::Started);
    let page = desk.page(Some(&ada), None).await;
    assert_eq!(texts(&page), [answered("ada-one", &[])]);
    assert_eq!(page.turns[0].prompt_id, request);
}

#[tokio::test]
async fn a_value_the_trigger_did_not_give_out_is_a_new_visitor_with_an_empty_page() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    desk.send(Some(&ada), "ada-one").await;
    assert_eq!(
        desk.visitor(Some(&ada)),
        ada,
        "a reload is the same visitor"
    );
    let other_trigger = Desk {
        trigger: new_trigger(
            &desk.runtime,
            &desk.session,
            &desk.agent,
            32141,
            AgentTriggerBusyPolicy::Queue,
        ),
        _root: crate::test_support::TestWorktree::new("visitor-other-trigger"),
        runtime: desk.runtime.clone(),
        session: desk.session.clone(),
        agent: desk.agent.clone(),
        owner_prompt: desk.owner_prompt.clone(),
        run: desk.run.clone(),
        answering: Default::default(),
    };
    let foreign = other_trigger.visitor(None);
    let mut changed = ada.clone().into_bytes();
    changed[0] = if changed[0] == b'A' { b'B' } else { b'A' };
    for value in [
        "",
        "ada",
        ".",
        &foreign,
        &String::from_utf8(changed).unwrap(),
    ] {
        assert!(desk.page(Some(value), None).await.turns.is_empty());
        let opened = desk.visitor(Some(value));
        assert!(opened != ada && opened != value);
    }
    assert!(desk.page(None, None).await.turns.is_empty());
    assert!(other_trigger.page(Some(&ada), None).await.turns.is_empty());
}

#[tokio::test]
async fn an_answer_that_comes_late_still_reaches_its_visitor() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    desk.begin(&request);
    desk.turn(&request, "I am looking.");
    let next = format!("task-catalog:{request}");
    desk.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::PrepareCatalogContinuation {
            room: desk.session.clone(),
            agent: desk.agent_of(&request),
            prompt: request.clone(),
            run: desk.run.clone(),
            next_prompt: next.clone(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    // Somebody else is served in between.
    desk.turn("owner-later", "OWNER-ANSWER");
    desk.begin(&next);
    desk.turn(&next, "Here ");
    // Longer than the clock's step, so the end differs from the turn's start and the text's.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    desk.output(
        TerminalOutputKind::ProviderOutput,
        &next,
        &format!("answer-{next}"),
        "it is.",
    );
    assert_eq!(
        desk.reply(&ada, &request).await.unwrap(),
        AgentTriggerReply::Pending
    );
    desk.settle(&next);
    let page = desk.page(Some(&ada), None).await;
    assert_eq!(
        texts(&page),
        [answered("ada-one", &["I am looking.", "Here it is."])]
    );
    assert_eq!(page.turns[0].state, AgentTriggerVisitorTurnState::Done);
    assert!(!page.turns[0].answered_elsewhere);
    let begun = page.turns[0].answers[1].at_ms;
    assert!(
        page.turns[0].finished_at_ms >= Some(begun + 20),
        "the time worked lasts until the last piece of the answer"
    );
}

#[tokio::test]
async fn an_answer_imported_again_into_a_later_turn_stays_with_its_own_sender() {
    use crate::history::SessionHistoryEntryKind::ProviderOutput;
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    desk.turn(&desk.owner_prompt, "OWNER-ANSWER");
    // Two programs: they share the trigger's agent, whoever else has one of their own.
    let (adas, _, ada) = desk.send(None, "ada-one").await;
    let (bens, _, ben) = desk.send(None, "ben-one").await;
    desk.begin(&adas);
    desk.turn(&adas, "ADA-ANSWER");
    desk.settle(&adas);
    desk.begin(&bens);
    desk.message(format!("prompt:{bens}"), &bens, "ben-one");
    let own = format!("claude:{}:message:msg_3:text:0:assistant", desk.run);
    desk.output(TerminalOutputKind::ProviderOutput, &bens, &own, "For ");
    // Claude's transcript names the same answers by ids of its own.
    for (item, text) in [
        ("6f1c0d9e-0001-4c51-9d5e-000000000001", "OWNER-ANSWER"),
        ("assistant-msg_2-0", "ADA-ANSWER"),
        ("assistant-msg_3-0", "For Ben."),
    ] {
        desk.imported(ProviderOutput, &bens, item, text);
    }
    desk.output(TerminalOutputKind::ProviderOutput, &bens, &own, "Ben.");
    desk.settle(&bens);
    assert_eq!(
        texts(&desk.page(Some(&ben), None).await),
        [answered("ben-one", &["For Ben."])]
    );
    assert_eq!(
        desk.reply(&ben, &bens).await.unwrap(),
        AgentTriggerReply::Completed {
            text: "For Ben.".into()
        }
    );
    assert_eq!(
        texts(&desk.page(Some(&ada), None).await),
        [answered("ada-one", &["ADA-ANSWER"])]
    );
}

#[tokio::test]
async fn an_answer_goes_on_for_its_visitor_after_the_kernel_restarted() {
    use crate::history::SessionHistoryEntryKind::UserPrompt;
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    desk.begin(&request);
    desk.turn(&request, "Room 12 ");
    for life in 1..=2 {
        desk.imported(
            UserPrompt,
            &request,
            &format!("recovery-{life}"),
            &format!(
                "[Chariox recovery operation chariox-recovery:{request}:{life}] Continue the active task."
            ),
        );
    }
    let answer = |key: &str, text: &str| {
        desk.output(TerminalOutputKind::ProviderOutput, &request, key, text);
    };
    answer("answer-resumed", "is free.");
    // What somebody typed into the provider's own window is a turn of its own.
    desk.imported(
        UserPrompt,
        &request,
        "typed",
        "OWNER-TYPED what does room 9 cost?",
    );
    answer("answer-typed", "OWNER-ANSWER room 9");
    desk.settle(&request);
    let page = desk.page(Some(&ada), None).await;
    assert_eq!(
        texts(&page),
        [answered("ada-one", &["Room 12 ", "is free."])]
    );
    assert_eq!(
        desk.reply(&ada, &request).await.unwrap(),
        AgentTriggerReply::Completed {
            text: "Room 12 is free.".into()
        }
    );
}

#[tokio::test]
async fn a_message_the_queue_refuses_is_no_request_of_the_visitor() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (taken, ..) = desk.send(Some(&ada), "ada-taken").await;
    desk.fill_queue(&desk.agent_of(&taken));
    let refused = desk
        .runtime
        .invoke_agent_trigger(
            InvokeAgentTriggerRequest {
                session_id: desk.session.clone(),
                trigger_id: desk.trigger.clone(),
                input: serde_json::json!({ "prompt": "ada-refused" }),
                http: None,
                visitor: Some(ada.clone()),
            },
            "local",
        )
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("overloaded"), "{refused}");
    let page = desk.page(Some(&ada), None).await;
    let asked: Vec<_> = page
        .turns
        .iter()
        .map(|turn| &turn.input["prompt"])
        .collect();
    assert_eq!(asked, ["ada-taken"]);
}

#[tokio::test]
async fn a_visitors_turn_ends_for_them_where_somebody_else_joins() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    desk.begin(&request);
    desk.turn(&request, "Room 12 is free.");
    desk.message(
        crate::history::steering_prompt_merge_key("owner-steer"),
        &request,
        "OWNER-STEER what does room 9 cost?",
    );
    desk.output(
        TerminalOutputKind::ProviderOutput,
        &request,
        "answer-after",
        "OWNER-ANSWER room 9",
    );
    desk.settle(&request);
    let page = desk.page(Some(&ada), None).await;
    assert_eq!(texts(&page), [answered("ada-one", &["Room 12 is free."])]);
    assert!(page.turns[0].answered_elsewhere);
    assert_eq!(
        desk.reply(&ada, &request).await.unwrap(),
        AgentTriggerReply::AnsweredElsewhere {
            text: "Room 12 is free.".into()
        }
    );
}

#[tokio::test]
async fn a_visitors_request_waits_when_the_running_turn_is_not_theirs() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Steer).await;
    let (ada, ben) = (desk.visitor(None), desk.visitor(None));
    desk.begin(&desk.owner_prompt);
    let owned = &desk.runtime.owned;
    let record = |value: &str, prompt: &str| {
        let visitor = owned
            .durable_state_store
            .trigger_visitor(&desk.session, &desk.trigger, value)
            .unwrap()
            .unwrap();
        owned
            .durable_state_store
            .record_visitor_request(
                &desk.session,
                &desk.trigger,
                &crate::durable_state::trigger_visitors::VisitorSender {
                    visitor,
                    from_page: true,
                },
                crate::durable_state::trigger_visitors::NewVisitorRequest {
                    prompt_id: prompt,
                    input: &serde_json::json!({ "prompt": prompt }),
                    sent_at_ms: 1,
                    agent_id: &desk.agent,
                },
            )
            .unwrap();
    };
    let may_join = |prompt: &str| {
        owned
            .visitor_request_may_join_turn(&desk.session, &desk.trigger, &desk.agent, prompt)
            .unwrap()
    };
    record(&ada, "ada-one");
    record(&ben, "ben-one");
    assert!(!may_join("ada-one"), "the owner's turn runs");
    // The running turn is ben's: ben joins it, ada does not.
    record(&ben, &desk.owner_prompt);
    assert!(!may_join("ada-one"));
    assert!(may_join("ben-one"));
}

#[tokio::test]
async fn a_program_that_joined_another_turn_reads_no_foreign_text() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Steer).await;
    desk.begin(&desk.owner_prompt);
    desk.turn(&desk.owner_prompt, "OWNER-ANSWER");
    let (request, outcome, value) = desk.send(None, "build failed").await;
    assert_eq!(outcome, AgentTriggerOutcome::Steered);
    desk.output(
        TerminalOutputKind::ProviderOutput,
        &desk.owner_prompt,
        "answer-after",
        "OWNER-ANSWER with the build",
    );
    assert_eq!(
        desk.reply(&value, &request).await.unwrap(),
        AgentTriggerReply::AnsweredElsewhere {
            text: String::new()
        }
    );
    let (_, _, second) = desk.send(None, "build green").await;
    assert_ne!(value, second, "each program request is read on its own");
    assert!(desk.reply(&second, &request).await.is_err());
}

#[tokio::test]
async fn older_requests_come_page_by_page_and_stay_the_visitors() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let (ada, ben) = (desk.visitor(None), desk.visitor(None));
    let store = &desk.runtime.owned.durable_state_store;
    for n in 0..45 {
        let value = if n % 2 == 0 { &ada } else { &ben };
        let visitor = store
            .trigger_visitor(&desk.session, &desk.trigger, value)
            .unwrap()
            .unwrap();
        store
            .record_visitor_request(
                &desk.session,
                &desk.trigger,
                &crate::durable_state::trigger_visitors::VisitorSender {
                    visitor,
                    from_page: true,
                },
                crate::durable_state::trigger_visitors::NewVisitorRequest {
                    prompt_id: &format!("old-{n}"),
                    input: &serde_json::json!({ "prompt": format!("n{n}") }),
                    sent_at_ms: n,
                    agent_id: &desk.agent,
                },
            )
            .unwrap();
    }
    let newest = desk.page(Some(&ada), None).await;
    assert_eq!(newest.turns.len(), 20);
    assert_eq!(newest.turns[19].input["prompt"], "n44");
    let older = desk.page(Some(&ada), newest.next_before).await;
    assert_eq!(
        texts(&older),
        [
            answered("n0", &[]),
            answered("n2", &[]),
            answered("n4", &[])
        ]
    );
    assert_eq!(older.next_before, None);
}

#[tokio::test]
async fn a_picture_is_read_only_when_an_answer_to_this_visitor_names_it() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let (ada, ben) = (desk.visitor(None), desk.visitor(None));
    let session = desk.runtime.owned.session_snapshot(&desk.session).unwrap();
    let worktree = desk
        .runtime
        .owned
        .picture_folders(&session, &desk.agent)
        .unwrap()
        .remove(0);
    // The start of every PNG file: it is no text, so it is answered as base64.
    std::fs::write(
        std::path::Path::new(&worktree).join("map.png"),
        b"\x89PNG\r\n\x1a\n",
    )
    .unwrap();
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    desk.begin(&request);
    desk.turn(
        &request,
        "The way: ![map](./map.png) and ![x](../outside.png)",
    );
    desk.settle(&request);
    assert_eq!(
        desk.page(Some(&ada), None).await.turns[0].images,
        ["./map.png"]
    );
    let read = |visitor: &str, image: usize| {
        desk.runtime.read_agent_trigger_picture(
            crate::local::ReadAgentTriggerPictureRequest {
                session_id: desk.session.clone(),
                trigger_id: desk.trigger.clone(),
                visitor: visitor.into(),
                prompt_id: request.clone(),
                image,
            },
            "local",
        )
    };
    assert!(matches!(
        read(&ada, 0).await.unwrap(),
        LocalDaemonResponse::WorkspaceFileContent { content }
            if content.content_base64.as_deref() == Some("iVBORw0KGgo=")
    ));
    assert!(read(&ada, 1).await.is_err());
    assert!(read(&ben, 0).await.is_err());
}

#[test]
fn picture_references_read_as_the_page_reads_them() {
    assert_eq!(
        image_references(
            "![a](charts/a.png \"t\") ![b](<my b.jpg>) ![c](file:///w/c%20d.webp?x#y)\n\
             ![d](https://example.org/d.png) ![e](notes.txt) ![f](//host/f.png) ![g] (g.png) [h](h.png)"
        ),
        ["charts/a.png", "my b.jpg", "/w/c d.webp"]
    );
    assert_eq!(
        image_references("![room [12]](a.png) ![x\\] y](b.png) ![open (c.png) ![é](d.png)"),
        ["a.png", "b.png", "d.png"]
    );
    for (reference, path) in [
        ("./charts/a.png", Some("charts/a.png")),
        ("/w/a.png", Some("a.png")),
        ("/work/a.png", None),
        ("../a.png", None),
        ("a/./b.png", None),
        ("a//b.png", None),
        ("a\\b.png", None),
        ("", None),
    ] {
        assert_eq!(workspace_image_path(reference, "/w/").as_deref(), path);
    }
}

#[tokio::test]
async fn visitor_pictures_resolve_short_mounts_and_block_escapes_and_other_visitors() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let (ada, ben) = (desk.visitor(None), desk.visitor(None));
    let (ada_req, ..) = desk.send(Some(&ada), "show pictures").await;
    let (ben_req, ..) = desk.send(Some(&ben), "ben picture").await;
    let ada_agent_id = desk.agent_of(&ada_req);
    let ben_agent_id = desk.agent_of(&ben_req);
    assert_ne!(ada_agent_id, ben_agent_id);
    assert!(desk
        .runtime
        .owned
        .agent_store
        .get_agent(&ada_agent_id)
        .unwrap()
        .answers_visitor());
    assert!(desk
        .runtime
        .owned
        .agent_store
        .get_agent(&ben_agent_id)
        .unwrap()
        .answers_visitor());

    let session = desk.runtime.owned.session_snapshot(&desk.session).unwrap();
    let ada_place = crate::provider::visitor_place::VisitorPlace::of(&desk.session, &ada_agent_id);
    let ben_place = crate::provider::visitor_place::VisitorPlace::of(&desk.session, &ben_agent_id);
    std::fs::create_dir_all(ada_place.files().join("sub")).unwrap();
    std::fs::create_dir_all(ben_place.files()).unwrap();

    let png_ada = b"\x89PNG\r\n\x1a\nada";
    let png_shared = b"\x89PNG\r\n\x1a\nshr";
    let png_ben = b"\x89PNG\r\n\x1a\nben";
    let shared_root = std::path::PathBuf::from(
        desk.runtime
            .owned
            .picture_folders(&session, &ada_agent_id)
            .unwrap()
            .remove(1),
    );
    std::fs::write(ada_place.files().join("sub/chart.png"), png_ada).unwrap();
    std::fs::write(shared_root.join("diagram.png"), png_shared).unwrap();
    std::fs::write(ben_place.files().join("secret.png"), png_ben).unwrap();
    let outside = shared_root.parent().unwrap().join("outside-pic.png");
    std::fs::write(&outside, b"\x89PNG\r\n\x1a\nout").unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            ben_place.files().join("secret.png"),
            ada_place.files().join("link-ben.png"),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, ada_place.files().join("link-out.png")).unwrap();
    }

    desk.begin(&ada_req);
    desk.turn(
        &ada_req,
        &format!(
            "![chart](/files/sub/chart.png) \
             ![diagram](/shared/diagram.png) \
             ![dotdot](/files/../secret.png) \
             ![dotdot2](/files/sub/../../secret.png) \
             ![encoded](/files/%2e%2e/secret.png) \
             ![prefix](/files2/sub/chart.png) \
             ![link-ben](/files/link-ben.png) \
             ![link-out](/files/link-out.png) \
             ![ben-host]({}/secret.png)",
            ben_place.files().display()
        ),
    );
    desk.settle(&ada_req);

    desk.begin(&ben_req);
    desk.turn(&ben_req, "![secret](/files/secret.png)");
    desk.settle(&ben_req);

    let ada_page = desk.page(Some(&ada), None).await;
    assert_eq!(
        ada_page.turns[0].images,
        ["/files/sub/chart.png", "/shared/diagram.png"],
        "only normalized pictures inside this visitor's own /files or /shared are admitted"
    );
    let ben_page = desk.page(Some(&ben), None).await;
    assert_eq!(ben_page.turns[0].images, ["/files/secret.png"]);

    let read = |visitor: &str, prompt_id: &str, image: usize| {
        desk.runtime.read_agent_trigger_picture(
            crate::local::ReadAgentTriggerPictureRequest {
                session_id: desk.session.clone(),
                trigger_id: desk.trigger.clone(),
                visitor: visitor.into(),
                prompt_id: prompt_id.into(),
                image,
            },
            "local",
        )
    };
    let expected_ada = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png_ada);
    let expected_shared =
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png_shared);
    let expected_ben = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png_ben);
    assert!(matches!(
        read(&ada, &ada_req, 0).await.unwrap(),
        LocalDaemonResponse::WorkspaceFileContent { content }
            if content.content_base64.as_deref() == Some(expected_ada.as_str())
    ));
    assert!(matches!(
        read(&ada, &ada_req, 1).await.unwrap(),
        LocalDaemonResponse::WorkspaceFileContent { content }
            if content.content_base64.as_deref() == Some(expected_shared.as_str())
    ));
    assert!(matches!(
        read(&ben, &ben_req, 0).await.unwrap(),
        LocalDaemonResponse::WorkspaceFileContent { content }
            if content.content_base64.as_deref() == Some(expected_ben.as_str())
    ));
    assert!(read(&ada, &ada_req, 2).await.is_err());
    assert!(read(&ben, &ada_req, 0).await.is_err());
    assert!(read(&ada, &ben_req, 0).await.is_err());

    // Ben's places resolve only Ben's /files, never Ada's files.
    let ben_places = desk
        .runtime
        .owned
        .picture_places(&session, &ben_agent_id)
        .unwrap();
    assert!(picture_in_places("/files/secret.png", &ben_places).is_some());
    assert!(picture_in_places("/files/sub/chart.png", &ben_places).is_none());
    assert!(picture_in_places(
        &ada_place
            .files()
            .join("sub/chart.png")
            .display()
            .to_string(),
        &ben_places
    )
    .is_none());

    crate::provider::visitor_place::remove_room(&desk.session);
}
