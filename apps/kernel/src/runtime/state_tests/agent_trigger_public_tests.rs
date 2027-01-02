use super::agent_trigger_visitors::tests::Desk;
use crate::durable_state::trigger_visitors::{NewVisitorRequest, VisitorSender};
use crate::error::DaemonError;
use crate::local::{
    AgentTriggerHttpBody, AgentTriggerInvocation, InvokeAgentTriggerRequest, LocalDaemonRequest,
    LocalDaemonResponse, OpenAgentTriggerVisitorRequest, ReadAgentTriggerPictureRequest,
    ReadAgentTriggerReplyRequest, ReadAgentTriggerTranscriptRequest, ResendTriggerDeliveryRequest,
    UpdateAgentTriggerRequest,
};
use crate::session::AgentTriggerBusyPolicy;
use chariox_kernel_state::runtime::state::agent_trigger_public::{
    for_a_stranger, PublicAddress, PublicVisits, BROWSERS, DAY_MS, DAY_REQUESTS,
};
use chariox_kernel_state::runtime::state::KernelRuntimeState;

fn address(session: &str, trigger: &str) -> PublicAddress {
    PublicAddress::from_ticket_subject(&format!("agent-trigger:{session}:{trigger}")).unwrap()
}

fn invoke(session: &str, trigger: &str, visitor: Option<&str>, text: &str) -> LocalDaemonRequest {
    LocalDaemonRequest::InvokeAgentTrigger(InvokeAgentTriggerRequest {
        session_id: session.into(),
        trigger_id: trigger.into(),
        input: serde_json::json!({ "prompt": text }),
        http: None,
        visitor: visitor.map(str::to_string),
    })
}

/// Every request the visitor's page sends, for one address.
fn page_requests(session: &str, trigger: &str) -> Vec<LocalDaemonRequest> {
    let (session_id, trigger_id) = (session.to_string(), trigger.to_string());
    vec![
        LocalDaemonRequest::OpenAgentTriggerVisitor(OpenAgentTriggerVisitorRequest {
            session_id: session_id.clone(),
            trigger_id: trigger_id.clone(),
            visitor: None,
        }),
        LocalDaemonRequest::ReadAgentTriggerTranscript(ReadAgentTriggerTranscriptRequest {
            session_id: session_id.clone(),
            trigger_id: trigger_id.clone(),
            visitor: None,
            before: None,
        }),
        LocalDaemonRequest::ReadAgentTriggerReply(ReadAgentTriggerReplyRequest {
            session_id: session_id.clone(),
            trigger_id: trigger_id.clone(),
            prompt_id: "request".into(),
            visitor: "somebody".into(),
        }),
        LocalDaemonRequest::ReadAgentTriggerPicture(ReadAgentTriggerPictureRequest {
            session_id,
            trigger_id,
            visitor: "somebody".into(),
            prompt_id: "request".into(),
            image: 0,
        }),
        invoke(session, trigger, Some("somebody"), "hello"),
    ]
}

fn open(desk: &Desk, open: bool) {
    desk.runtime
        .owned
        .session_store
        .write()
        .open_agent_trigger_to_everybody(&desk.session, &desk.trigger, open, None)
        .unwrap();
}

/// What the kernel's ordinary path does with an admitted request, without the command around it.
async fn ordinary(
    runtime: &KernelRuntimeState,
    request: LocalDaemonRequest,
    owner: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::OpenAgentTriggerVisitor(r) => {
            runtime.open_agent_trigger_visitor(r, owner)
        }
        LocalDaemonRequest::ReadAgentTriggerTranscript(r) => {
            runtime.read_agent_trigger_transcript(r, owner).await
        }
        LocalDaemonRequest::ReadAgentTriggerReply(r) => {
            runtime.read_agent_trigger_reply(r, owner).await
        }
        LocalDaemonRequest::ReadAgentTriggerPicture(r) => {
            runtime.read_agent_trigger_picture(r, owner).await
        }
        LocalDaemonRequest::InvokeAgentTrigger(r) => runtime.invoke_agent_trigger(r, owner).await,
        LocalDaemonRequest::ResendTriggerDelivery(r) => {
            runtime.resend_trigger_delivery(r, owner).await
        }
        other => panic!("a visitor's {other:?} reached the ordinary path"),
    }
}

async fn ask_at(
    desk: &Desk,
    address: &PublicAddress,
    browser: &str,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    desk.runtime
        .answer_public_visitor(address, browser, request, |request, owner| async move {
            ordinary(&desk.runtime, request, &owner).await
        })
        .await
}

async fn ask(
    desk: &Desk,
    browser: &str,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    ask_at(
        desk,
        &address(&desk.session, &desk.trigger),
        browser,
        request,
    )
    .await
}

fn invocation(answer: Result<LocalDaemonResponse, DaemonError>) -> AgentTriggerInvocation {
    match answer.unwrap() {
        LocalDaemonResponse::AgentTriggerInvoked { invocation } => invocation,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_ticket_names_exactly_one_address() {
    for subject in [
        "",
        "agent-trigger",
        "agent-trigger:room",
        "agent-trigger:room:",
        "agent-trigger::trigger",
        "agent-trigger:room:trigger:more",
        "client:room:trigger",
        "Agent-Trigger:room:trigger",
    ] {
        assert_eq!(
            PublicAddress::from_ticket_subject(subject),
            None,
            "{subject}"
        );
    }
    assert!(PublicAddress::from_ticket_subject("agent-trigger:room:trigger").is_some());
}

#[test]
fn only_the_pages_own_requests_for_its_own_address_are_taken() {
    let here = address("room", "trigger");
    for request in page_requests("room", "trigger") {
        assert!(here.takes(&request), "{request:?}");
    }
    for (session, trigger) in [("room", "other"), ("other", "trigger")] {
        for request in page_requests(session, trigger) {
            assert!(!here.takes(&request), "another address: {request:?}");
        }
    }
    let with = |change: fn(&mut InvokeAgentTriggerRequest)| {
        let LocalDaemonRequest::InvokeAgentTrigger(mut request) =
            invoke("room", "trigger", Some("somebody"), "hello")
        else {
            unreachable!()
        };
        change(&mut request);
        LocalDaemonRequest::InvokeAgentTrigger(request)
    };
    let resend = |session: &str, visitor: Option<&str>| {
        LocalDaemonRequest::ResendTriggerDelivery(ResendTriggerDeliveryRequest {
            session_id: session.into(),
            prompt_id: "request".into(),
            visitor: visitor.map(str::to_string),
        })
    };
    assert!(here.takes(&resend("room", Some("somebody"))));
    let update = LocalDaemonRequest::UpdateAgentTrigger(UpdateAgentTriggerRequest {
        session_id: "room".into(),
        trigger_id: "trigger".into(),
        busy_policy: None,
        prompt: None,
        enabled: None,
        new_key: false,
        open_to_everybody: Some(true),
        visitor_access: None,
    });
    let mut refused = vec![
        ("a program's request", with(|r| r.visitor = None)),
        (
            "a webhook's body",
            with(|r| {
                r.http = Some(AgentTriggerHttpBody {
                    body_base64: String::new(),
                    content_type: "text/plain".into(),
                })
            }),
        ),
        ("no text", with(|r| r.input = serde_json::json!({}))),
        ("blank text", with(|r| r.input["prompt"] = " \n".into())),
        (
            "a text that is none",
            with(|r| r.input["prompt"] = 7.into()),
        ),
        ("another field", with(|r| r.input["system"] = "x".into())),
        ("no object", with(|r| r.input = "hello".into())),
        ("the owner's resend", resend("room", None)),
        ("another Room's resend", resend("other", Some("somebody"))),
        ("the switch itself", update),
    ];
    for (name, request) in [
        ("machine", serde_json::json!({ "GetDaemonHealth": null })),
        ("secrets", serde_json::json!({ "ListCredentials": null })),
        ("settings", serde_json::json!({ "GetUserConfig": null })),
        ("clients", serde_json::json!({ "ListPairedClients": null })),
        (
            "Room",
            serde_json::json!({ "GetSessionState": { "session_id": "room" } }),
        ),
        (
            "agents",
            serde_json::json!({ "ListAgents": { "session_id": "room" } }),
        ),
        (
            "the address's options",
            serde_json::json!({ "ReadAgentTriggerHttpOptions": { "session_id": "room", "trigger_id": "trigger" } }),
        ),
    ] {
        refused.push((name, serde_json::from_value(request).expect(name)));
    }
    for (name, request) in refused {
        assert!(!here.takes(&request), "{name}: {request:?}");
    }
}

#[tokio::test]
async fn an_address_is_closed_until_its_owner_opens_it_and_a_stranger_cannot_tell_it_from_none() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let missing = address(&desk.session, "no-such-trigger");
    let nowhere = address("no-such-room", &desk.trigger);
    let none = |answer: Result<LocalDaemonResponse, DaemonError>| answer.unwrap_err().to_string();
    let words = none(
        ask_at(
            &desk,
            &missing,
            "ada",
            page_requests(&desk.session, "no-such-trigger").remove(0),
        )
        .await,
    );
    assert_eq!(
        words,
        none(
            ask_at(
                &desk,
                &nowhere,
                "ada",
                page_requests("no-such-room", &desk.trigger).remove(0)
            )
            .await
        )
    );
    for turned_off_again in [false, true] {
        if turned_off_again {
            open(&desk, true);
            assert!(ask(
                &desk,
                "ada",
                page_requests(&desk.session, &desk.trigger).remove(0)
            )
            .await
            .is_ok());
            open(&desk, false);
        }
        for request in page_requests(&desk.session, &desk.trigger) {
            assert_eq!(words, none(ask(&desk, "ada", request).await));
        }
    }
}

#[tokio::test]
async fn a_stranger_gets_an_agent_of_their_own_and_reads_only_their_own_page() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    open(&desk, true);
    let visitor = |answer: Result<LocalDaemonResponse, DaemonError>| match answer.unwrap() {
        LocalDaemonResponse::AgentTriggerVisitorOpened { visitor } => visitor,
        other => panic!("{other:?}"),
    };
    let first = || page_requests(&desk.session, &desk.trigger).remove(0);
    let ada = visitor(ask(&desk, "ada-key", first()).await);
    let ben = visitor(ask(&desk, "ben-key", first()).await);
    let request = invoke(&desk.session, &desk.trigger, Some(&ada), "ada's words");
    let AgentTriggerInvocation::Accepted { prompt_id, .. } =
        invocation(ask(&desk, "ada-key", request).await)
    else {
        panic!("the request is accepted")
    };
    let session = desk.runtime.owned.session_snapshot(&desk.session).unwrap();
    let (active, queued) = desk
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &desk.agent);
    assert!(
        !active
            .iter()
            .chain(queued.iter())
            .any(|prompt| prompt.id() == prompt_id),
        "the owner's agent did not get it"
    );
    let page = |visitor: &str| {
        LocalDaemonRequest::ReadAgentTriggerTranscript(ReadAgentTriggerTranscriptRequest {
            session_id: desk.session.clone(),
            trigger_id: desk.trigger.clone(),
            visitor: Some(visitor.into()),
            before: None,
        })
    };
    let turns = |answer: Result<LocalDaemonResponse, DaemonError>| match answer.unwrap() {
        LocalDaemonResponse::AgentTriggerTranscript { page } => page.turns.len(),
        other => panic!("{other:?}"),
    };
    assert_eq!(turns(ask(&desk, "ada-key", page(&ada)).await), 1);
    assert_eq!(turns(ask(&desk, "ben-key", page(&ben)).await), 0);
    let reply = |visitor: &str| {
        LocalDaemonRequest::ReadAgentTriggerReply(ReadAgentTriggerReplyRequest {
            session_id: desk.session.clone(),
            trigger_id: desk.trigger.clone(),
            prompt_id: prompt_id.clone(),
            visitor: visitor.into(),
        })
    };
    assert!(ask(&desk, "ada-key", reply(&ada)).await.is_ok());
    assert!(ask(&desk, "ben-key", reply(&ben)).await.is_err());
}

/// The provider did not confirm this request: the page offers to send it again.
fn unconfirmed(desk: &Desk, prompt: &str) {
    let mut store = desk.runtime.owned.session_store.write();
    store
        .settle_steered_firing(
            &desk.session,
            Some(&desk.trigger),
            crate::session::unix_epoch_ms(),
            Some(crate::session::TriggerDelivery::not_confirmed(
                prompt,
                &desk.trigger,
                &desk.agent_of(prompt),
                crate::session::PromptOrigin::Http,
                "ada's words",
                AgentTriggerBusyPolicy::Queue,
                crate::session::unix_epoch_ms(),
            )),
        )
        .unwrap();
}

#[tokio::test]
async fn sending_again_answers_with_the_visitors_page_and_only_at_their_own_address() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    open(&desk, true);
    let ada = desk.visitor(None);
    let (prompt, ..) = desk.send(Some(&ada), "ada's words").await;
    unconfirmed(&desk, &prompt);
    let again = |visitor: &str| {
        LocalDaemonRequest::ResendTriggerDelivery(ResendTriggerDeliveryRequest {
            session_id: desk.session.clone(),
            prompt_id: prompt.clone(),
            visitor: Some(visitor.into()),
        })
    };
    // The same Room's second open address, with the first one's request.
    let other = desk
        .runtime
        .owned
        .session_store
        .write()
        .create_agent_http_trigger(
            &desk.session,
            &desk.agent,
            "local",
            std::num::NonZeroU16::new(32141).unwrap(),
            crate::session::AgentHttpOptions::from_request(Default::default()).unwrap(),
            AgentTriggerBusyPolicy::Queue,
            None,
        )
        .unwrap()
        .id()
        .to_string();
    desk.runtime
        .owned
        .session_store
        .write()
        .open_agent_trigger_to_everybody(&desk.session, &other, true, None)
        .unwrap();
    let elsewhere = address(&desk.session, &other);
    assert!(ask_at(&desk, &elsewhere, "ada-key", again(&ada))
        .await
        .is_err());
    let ben = desk.visitor(None);
    assert!(ask(&desk, "ben-key", again(&ben)).await.is_err());
    let answer = ask(&desk, "ada-key", again(&ada)).await.unwrap();
    let LocalDaemonResponse::AgentTriggerTranscript { page } = answer else {
        panic!("a stranger was answered with {answer:?}")
    };
    assert!(
        page.ingress_id.is_empty(),
        "resend transcript must never disclose the owner's local ingress key: {}",
        page.ingress_id
    );
    // Their page lists the message twice, and offers to send neither again.
    let [first, second] = &page.turns[..] else {
        panic!("{:?}", page.turns)
    };
    assert_eq!(first.prompt_id, prompt);
    assert_eq!(second.input, first.input);
    assert!(!first.not_confirmed && !second.not_confirmed);
    let session = desk.runtime.owned.session_snapshot(&desk.session).unwrap();
    assert!(
        for_a_stranger(LocalDaemonResponse::TriggerDeliveryResent { session }).is_err(),
        "a Room never goes to a stranger"
    );
}

#[test]
fn one_browser_and_one_address_each_have_a_limit() {
    let (here, there) = (address("room", "trigger"), address("room", "other"));
    let mut visits = PublicVisits::default();
    let now = 1_000_000;
    for _ in 0..3 {
        assert!(visits.admit(&here, "ada", true, now));
    }
    assert!(!visits.admit(&here, "ada", true, now), "three at once");
    assert!(visits.admit(&here, "ada", false, now), "reads count apart");
    assert!(visits.admit(&there, "ada", true, now), "so do addresses");
    assert!(!visits.admit(&here, "ada", true, now + 9_999));
    assert!(visits.admit(&here, "ada", true, now + 10_000));
    assert!(!visits.admit(&here, "ada", true, now + 10_000), "then one");

    // New keys do not get around the address's own limit, and a refused browser does not use it up.
    let mut visits = PublicVisits::default();
    for _ in 0..100 {
        visits.admit(&here, "ada", true, now);
    }
    for number in 0..17 {
        assert!(visits.admit(&here, &format!("key-{number}"), true, now));
    }
    assert!(!visits.admit(&here, "one-more", true, now));
    assert!(visits.admit(&here, "one-more", true, now + 2_000));

    let mut visits = PublicVisits::default();
    for number in 0..BROWSERS + 50 {
        visits.admit(
            &here,
            &format!("key-{number}"),
            false,
            now + 1_000 * number as u64,
        );
    }
    assert_eq!(
        visits.tracked_browsers_len(&here),
        Some((BROWSERS, BROWSERS))
    );
}

#[tokio::test]
async fn an_address_takes_no_more_than_its_days_requests_and_the_owners_programs_do_not_count() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    open(&desk, true);
    let store = &desk.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let note = |number: u64, from_page: bool, sent_at_ms: u64| {
        let (_, visitor) = store
            .new_trigger_visitor(&desk.session, &desk.trigger)
            .unwrap();
        let prompt_id = format!("{from_page}-{number}");
        let input = serde_json::json!({ "prompt": "earlier" });
        store
            .record_visitor_request(
                &desk.session,
                &desk.trigger,
                &VisitorSender { visitor, from_page },
                NewVisitorRequest {
                    prompt_id: &prompt_id,
                    input: &input,
                    sent_at_ms,
                    agent_id: &desk.agent,
                },
            )
            .unwrap();
    };
    // The last free one is still served; programs and yesterday's strangers take none.
    for number in 0..DAY_REQUESTS - 1 {
        note(number, true, now);
    }
    note(0, false, now);
    note(DAY_REQUESTS, true, now - DAY_MS - 1_000);
    let send = || invoke(&desk.session, &desk.trigger, Some(""), "hello");
    assert!(matches!(
        invocation(ask(&desk, "ada-key", send()).await),
        AgentTriggerInvocation::Accepted { .. }
    ));
    assert_eq!(
        invocation(ask(&desk, "ben-key", send()).await),
        AgentTriggerInvocation::LimitReached
    );
    assert!(
        ask(
            &desk,
            "ben-key",
            page_requests(&desk.session, &desk.trigger).remove(1)
        )
        .await
        .is_ok(),
        "the page itself still opens"
    );
}

#[tokio::test]
async fn too_many_messages_of_one_browser_are_answered_with_busy() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    open(&desk, true);
    let ada = desk.visitor(None);
    let mut answers = Vec::new();
    for _ in 0..4 {
        let request = invoke(&desk.session, &desk.trigger, Some(&ada), "again");
        answers.push(invocation(ask(&desk, "ada-key", request).await));
    }
    assert_eq!(answers.pop(), Some(AgentTriggerInvocation::Busy));
    assert!(answers
        .iter()
        .all(|answer| matches!(answer, AgentTriggerInvocation::Accepted { .. })));
}

#[tokio::test]
async fn only_an_http_trigger_opens_and_a_refused_change_changes_nothing() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let schedule = desk
        .runtime
        .owned
        .session_store
        .write()
        .create_agent_schedule_trigger(
            &desk.session,
            &desk.agent,
            "local",
            crate::session::AgentSchedule::interval(
                3_600,
                crate::session::AgentTriggerRepeat::Every,
            ),
            AgentTriggerBusyPolicy::Queue,
            Some("the owner's words".into()),
        )
        .unwrap()
        .id()
        .to_string();
    let update = |trigger: &str, prompt: Option<&str>, open: Option<bool>| {
        desk.runtime.update_agent_trigger(
            UpdateAgentTriggerRequest {
                session_id: desk.session.clone(),
                trigger_id: trigger.into(),
                busy_policy: None,
                prompt: prompt.map(str::to_string),
                enabled: None,
                new_key: false,
                open_to_everybody: open,
                visitor_access: None,
            },
            "local",
        )
    };
    let state = |trigger: &str| {
        let session = desk.runtime.owned.session_snapshot(&desk.session).unwrap();
        let found = session
            .agent_triggers()
            .iter()
            .find(|known| known.id() == trigger)
            .unwrap();
        (found.prompt().to_string(), found.open_to_everybody())
    };
    assert!(update(&schedule, Some("new words"), Some(true))
        .await
        .is_err());
    assert_eq!(state(&schedule), ("the owner's words".to_string(), false));
    let before = state(&desk.trigger);
    assert!(!before.1, "off until the owner turns it on");
    assert!(update(&desk.trigger, Some(" "), Some(true)).await.is_err());
    assert_eq!(state(&desk.trigger), before);
    update(&desk.trigger, None, Some(true)).await.unwrap();
    assert!(state(&desk.trigger).1);
    update(&desk.trigger, Some("other words"), None)
        .await
        .unwrap();
    assert!(state(&desk.trigger).1, "another change leaves it as it is");
    update(&desk.trigger, None, Some(false)).await.unwrap();
    assert!(!state(&desk.trigger).1);
    assert!(
        update("no-such-trigger", None, Some(true)).await.is_err(),
        "a missing trigger is not opened"
    );
}
