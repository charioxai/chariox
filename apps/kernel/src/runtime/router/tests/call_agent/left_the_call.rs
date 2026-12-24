//! Row 1981: the call agent ends its turn while the call goes on. Nobody would answer the caller's next words, so the
//! caller hears a short sentence within a few seconds and the person is asked to take the call.
use super::*;

const CAUSE: &str = "The call agent stopped before the call was over";

fn end_the_agents_turn(rig: &Rig) {
    let state = rig.harness.runtime_state();
    rig.harness
        .block_on_test_task(state.end_agent_turn_for_tests(&rig.session_id, &rig.agent_id, false))
        .expect("the agent's turn ends normally");
}

fn wait(rig: &Rig, time: Duration) {
    // The timer needs the runtime, so it is made inside the task.
    rig.harness
        .block_on_test_task(async move { tokio::time::sleep(time).await });
}

fn one_moment_said(rig: &Rig) -> bool {
    rig.spoken()
        .iter()
        .any(|said| said == "One moment, please.")
}

/// From the caller's words on: the sentence and the card within a few seconds, with the reason in plain words.
fn assert_the_person_is_asked(rig: &Rig, call_id: &str) {
    let since = Instant::now();
    rig.until("the caller hears someone is coming", || {
        one_moment_said(rig)
    });
    rig.until("call_hand_over", || rig.card("call_hand_over").is_some());
    assert!(
        since.elapsed() < Duration::from_secs(5),
        "the caller waited {:?}",
        since.elapsed()
    );
    let (_, card) = rig.card("call_hand_over").unwrap();
    assert_eq!(card.message(), format!("Take over the call? {CAUSE}."));
    assert_no_internal_call_jargon("hand_over card", card.message());
    let body = format!("{CAUSE}, so the call is being handed to you.");
    assert!(
        rig.notices().iter().any(|(title, text)| title
            == "Your call assistant stopped during a call"
            && text.as_deref() == Some(body.as_str())),
        "{:?}",
        rig.notices()
    );
    rig.answer_card("call_hand_over", "take_over");
    rig.until("the person has the call", || {
        rig.open_calls()
            .iter()
            .any(|call| call.call_id == call_id && call.handler == CallHandler::Person)
    });
}

#[test]
fn row_1981_words_after_the_agents_turn_ended_bring_the_person() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-1981-next-words");
    let call = agent_on_a_call(&rig, "+12025550181");
    wait(&rig, Duration::from_millis(1500));
    end_the_agents_turn(&rig);

    // A caller who says nothing is not cut off: nothing is owed to them yet.
    wait(&rig, Duration::from_secs(4));
    assert!(!one_moment_said(&rig));
    assert!(rig.card("call_hand_over").is_none());

    rig.harness
        .runtime_state()
        .calls()
        .test_voice()
        .caller_says("Are you still there?");
    assert_the_person_is_asked(&rig, &call.call_id);
}

#[test]
fn row_1981_words_the_agent_heard_and_left_unanswered_bring_the_person() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-1981-heard");
    let call = agent_on_a_call(&rig, "+12025550182");
    let listen = rig.tool("chariox.call.speak", serde_json::json!({"text":""}));
    rig.harness
        .runtime_state()
        .calls()
        .test_voice()
        .caller_says("Can he call me back?");
    assert_eq!(rig.finish(listen).unwrap()["heard"], "Can he call me back?");

    // While its turn runs the agent may think; the stall bound of row 1273 is the only clock.
    wait(&rig, Duration::from_secs(4));
    assert!(!one_moment_said(&rig));

    end_the_agents_turn(&rig);
    assert_the_person_is_asked(&rig, &call.call_id);
}

#[test]
fn row_1981_an_agent_that_answered_and_ended_its_turn_is_left_alone_until_the_caller_speaks() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-1981-answered");
    agent_on_a_call(&rig, "+12025550183");
    let listen = rig.tool("chariox.call.speak", serde_json::json!({"text":""}));
    rig.harness
        .runtime_state()
        .calls()
        .test_voice()
        .caller_says("Hello?");
    rig.finish(listen).unwrap();
    rig.finish(rig.tool(
        "chariox.call.speak",
        serde_json::json!({"text":"One second, I am looking.", "wait":false}),
    ))
    .unwrap();
    end_the_agents_turn(&rig);
    wait(&rig, Duration::from_secs(4));
    assert!(!one_moment_said(&rig));
    assert!(rig.card("call_hand_over").is_none());
}

/// The agent places the call in a turn it already has and ends that turn before the watchdog looks for the first time.
#[test]
fn row_1981_an_agent_that_placed_a_call_and_stopped_at_once_brings_the_person() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-1981-placed");
    rig.person_prompt("Call the clinic and ask for the opening hours.");
    let dialing = rig
        .finish(rig.tool(
            "chariox.call.place",
            serde_json::json!({"number": "+49 30 1234567", "goal": "Ask for the opening hours."}),
        ))
        .unwrap();
    end_the_agents_turn(&rig);
    assert_eq!(dialing["event"], "dialing");
    let call_id = dialing["call"]["call_id"].as_str().unwrap().to_string();
    let (modem, _) = rig.harness.runtime_state().calls().test_parts();
    let dialled = harness_calls(&rig, &modem);
    modem.remote_answer("0", &dialled).unwrap();
    rig.signal(ModemSignal::Calls);
    rig.until("the disclosure", || {
        rig.spoken().first().map(String::as_str) == Some(DISCLOSURE_OUTGOING)
    });
    assert!(rig.card("call_hand_over").is_none());

    rig.harness
        .runtime_state()
        .calls()
        .test_voice()
        .caller_says("Clinic, good morning?");
    assert_the_person_is_asked(&rig, &call_id);
}
