// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1965's drill, a second call about a second after the first: the call agent's turn runs on a little after its
//! call, and the second caller's "agent answers" was refused for that. It now waits a moment while the call rings.
use super::*;

/// The first caller hangs up; the agent is still in its turn for that call, as it is while it writes its summary.
fn just_off_a_call() -> Rig {
    let rig = Rig::new("call-agent-second-call");
    let first = agent_on_a_call(&rig, "+12025550165");
    the_caller_hangs_up(&rig, &first);
    rig
}

fn the_caller_hangs_up(rig: &Rig, call: &CallSnapshot) {
    let state = rig.harness.runtime_state();
    let (modem_id, modem_call_id) = state.calls().modem_identity(&call.call_id).unwrap();
    let (modem, _) = state.calls().test_parts();
    modem.remote_hangup(&modem_id, &modem_call_id).unwrap();
    rig.signal(ModemSignal::Calls);
    rig.until("the call is over", || rig.open_calls().is_empty());
}

fn wait(rig: &Rig, time: Duration) {
    // The timer needs the runtime, so it is made inside the task.
    rig.harness
        .block_on_test_task(async move { tokio::time::sleep(time).await });
}

fn end_the_agents_turn(rig: &Rig) {
    let state = rig.harness.runtime_state();
    rig.harness
        .block_on_test_task(state.end_agent_turn_for_tests(&rig.session_id, &rig.agent_id, false))
        .expect("the agent's turn ends normally");
}

/// During the wait the card says why nothing happens yet, and the person can still take or decline the call.
fn assert_the_waiting_card(rig: &Rig) {
    rig.until("the card during the wait", || {
        rig.card("incoming_call")
            .is_some_and(|(_, card)| card.message() == "Your agent is finishing the last call")
    });
    let (_, card) = rig.card("incoming_call").unwrap();
    let choices: Vec<&str> = card.choices().iter().map(|choice| choice.id()).collect();
    assert_eq!(choices, ["answer", "decline"]);
}

/// The person's tap on a card that may be gone at this moment.
fn tap(rig: &Rig, card: &(String, RuntimeInteraction), choice: &str) {
    let _ = rig
        .harness
        .dispatch(LocalDaemonRequest::RespondToInteraction(
            RespondToInteractionRequest {
                session_id: card.0.clone(),
                interaction_id: card.1.id().into(),
                choice_id: choice.into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            },
        ));
}

fn assert_still_rings_untouched(rig: &Rig) {
    let call = rig.open_calls().remove(0);
    assert_eq!(call.state, CallState::RingingIn);
    assert_eq!(call.agent_unavailable, None);
}

fn assert_the_agent_answers(rig: &Rig, number: &str) {
    rig.until("the agent has the second call", || {
        rig.open_calls().iter().any(|call| {
            call.number.as_deref() == Some(number)
                && call.state == CallState::Active
                && matches!(call.handler, CallHandler::Agent { .. })
        })
    });
    assert_eq!(rig.open_calls()[0].agent_unavailable, None);
}

#[test]
fn a_second_call_waits_for_the_turn_of_the_call_before() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    rig.ring("+12025550166");
    rig.answer_card("incoming_call", "agent_answers");
    wait(&rig, Duration::from_millis(800));
    assert_still_rings_untouched(&rig);
    assert_the_waiting_card(&rig);
    end_the_agents_turn(&rig);
    assert_the_agent_answers(&rig, "+12025550166");
}

/// The open card's offer is looked at again once a second.
const OFFER_LOOKS: Duration = Duration::from_millis(2300);

#[test]
fn the_card_offers_the_agent_while_it_only_finishes_the_call_before() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    rig.ring("+12025550166");
    rig.until("the ringing card", || rig.card("incoming_call").is_some());
    assert!(rig.card_offers_the_agent(), "as the card opens");
    let until = Instant::now() + OFFER_LOOKS;
    while Instant::now() < until {
        wait(&rig, Duration::from_millis(100));
        assert!(rig.card_offers_the_agent(), "while the card is up");
    }
    // The same turn for anything else is a reason not to offer the agent.
    let state = rig.harness.runtime_state();
    state.calls().set_call_turn("an-earlier-turn");
    rig.until("the reason", || !rig.card_offers_the_agent());
    assert_eq!(
        rig.why_no_agent_on_the_card(),
        "Your agent is working on something else."
    );
}

#[test]
fn the_waiting_card_does_not_offer_the_agent_again() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    rig.ring("+12025550166");
    rig.answer_card("incoming_call", "agent_answers");
    assert_the_waiting_card(&rig);
    let until = Instant::now() + OFFER_LOOKS;
    while Instant::now() < until {
        wait(&rig, Duration::from_millis(100));
        assert_the_waiting_card(&rig);
        let (_, card) = rig.card("incoming_call").unwrap();
        assert_eq!(card.call().unwrap().agent_unavailable, None);
    }
}

#[test]
fn a_second_call_the_policy_gives_the_agent_waits_with_its_card_up() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    let caller = allow_automatic_answer(&rig, true);
    let since = Instant::now();
    rig.ring(&caller);
    assert!(
        since.elapsed() < Duration::from_secs(3),
        "the watcher goes on: {:?}",
        since.elapsed()
    );
    assert_the_waiting_card(&rig);
    assert_still_rings_untouched(&rig);
    end_the_agents_turn(&rig);
    assert_the_agent_answers(&rig, &caller);
    rig.until("no card", || rig.card("incoming_call").is_none());
}

/// On 18 December some calls were followed by another short turn of the agent, right behind the one for the call.
#[test]
fn a_second_call_also_waits_for_a_turn_right_behind_the_one_of_the_call_before() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    rig.ring("+12025550166");
    rig.answer_card("incoming_call", "agent_answers");
    assert_the_waiting_card(&rig);
    // From here the turn it is in counts as one for something else.
    let state = rig.harness.runtime_state();
    state.calls().set_call_turn("an-earlier-turn");
    wait(&rig, Duration::from_millis(700));
    assert_still_rings_untouched(&rig);
    assert_the_waiting_card(&rig);
    end_the_agents_turn(&rig);
    assert_the_agent_answers(&rig, "+12025550166");
}

#[test]
fn a_second_call_goes_back_to_the_person_when_the_turn_does_not_end() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    rig.ring("+12025550166");
    let since = Instant::now();
    rig.answer_card("incoming_call", "agent_answers");
    // The card stays up with its buttons all the time.
    wait(&rig, Duration::from_millis(6500));
    assert_still_rings_untouched(&rig);
    assert_the_waiting_card(&rig);
    rig.until("the reason", || {
        rig.open_calls()[0].agent_unavailable.is_some()
    });
    assert!(since.elapsed() > Duration::from_secs(7));
    let call = rig.open_calls().remove(0);
    assert_eq!(call.state, CallState::RingingIn);
    assert_eq!(
        call.agent_unavailable.as_deref(),
        Some("Your agent is working on something else.")
    );
    rig.until("the card again with all its choices", || {
        rig.card("incoming_call").is_some_and(|(_, card)| {
            card.message() == "Incoming call"
                && card
                    .choices()
                    .iter()
                    .any(|choice| choice.id() == "agent_answers")
        })
    });
}

#[test]
fn a_second_caller_who_gives_up_while_waiting_is_not_answered() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    let second = rig.ring("+12025550166");
    let said = rig.spoken().len();
    rig.answer_card("incoming_call", "agent_answers");
    wait(&rig, Duration::from_millis(300));
    the_caller_hangs_up(&rig, &second);
    end_the_agents_turn(&rig);
    wait(&rig, Duration::from_millis(500));
    assert!(rig.open_calls().is_empty());
    assert_eq!(rig.spoken().len(), said, "nothing was said");
    assert!(!rig.harness.runtime_state().calls().agent_on_call());
}

#[test]
fn the_person_takes_the_second_call_during_the_wait_and_the_agent_stays_out() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    rig.ring("+12025550166");
    let said = rig.spoken().len();
    rig.answer_card("incoming_call", "agent_answers");
    assert_the_waiting_card(&rig);
    rig.answer_card("incoming_call", "answer");
    rig.until("the person has the call", || {
        rig.open_calls()
            .iter()
            .any(|call| call.state == CallState::Active && call.handler == CallHandler::Person)
    });
    end_the_agents_turn(&rig);
    wait(&rig, Duration::from_millis(700));
    let call = rig.open_calls().remove(0);
    assert_eq!(call.state, CallState::Active);
    assert_eq!(call.handler, CallHandler::Person);
    assert_eq!(rig.spoken().len(), said, "the agent said nothing");
    assert!(!rig.harness.runtime_state().calls().agent_on_call());
    assert!(rig.card("incoming_call").is_none());
}

#[test]
fn the_person_declines_the_second_call_during_the_wait_and_the_agent_stays_out() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    rig.ring("+12025550166");
    let said = rig.spoken().len();
    rig.answer_card("incoming_call", "agent_answers");
    assert_the_waiting_card(&rig);
    rig.answer_card("incoming_call", "decline");
    rig.until("the call is over", || rig.open_calls().is_empty());
    end_the_agents_turn(&rig);
    wait(&rig, Duration::from_millis(700));
    assert!(rig.open_calls().is_empty());
    assert_eq!(rig.spoken().len(), said, "the agent said nothing");
    assert!(!rig.harness.runtime_state().calls().agent_on_call());
    assert!(rig.card("incoming_call").is_none());
}

/// The person taps in the same moment in which the agent becomes free: one of them has the call, never both, and no
/// card stays behind.
fn race_at_the_end_of_the_turn(choice: &str) {
    let rig = Rig::new("call-agent-second-call-race");
    for (round, after_ms) in [0, 10, 25, 40, 50, 60, 80, 120].into_iter().enumerate() {
        let first = agent_on_a_call(&rig, &format!("+1202555017{round}"));
        the_caller_hangs_up(&rig, &first);
        let second = rig.ring(&format!("+1202555018{round}"));
        rig.answer_card("incoming_call", "agent_answers");
        assert_the_waiting_card(&rig);
        let card = rig.card("incoming_call").unwrap();
        end_the_agents_turn(&rig);
        wait(&rig, Duration::from_millis(after_ms));
        tap(&rig, &card, choice);
        rig.until("somebody has decided", || {
            rig.open_calls()
                .iter()
                .all(|call| call.state == CallState::Active)
        });
        wait(&rig, Duration::from_millis(400));
        assert!(rig.card("incoming_call").is_none(), "{after_ms} ms");
        let on_call = rig.harness.runtime_state().calls().agent_on_call();
        match rig.open_calls().first() {
            Some(call) if call.handler == CallHandler::Person => {
                assert_eq!(choice, "answer");
                assert!(!on_call, "{after_ms} ms: the agent talks too");
                the_caller_hangs_up(&rig, &second);
            }
            Some(call) => {
                assert_eq!(call.state, CallState::Active);
                assert!(on_call, "{after_ms} ms: nobody is on the call");
                the_caller_hangs_up(&rig, &second);
                end_the_agents_turn(&rig);
            }
            None => {
                assert_eq!(choice, "decline");
                assert!(!on_call, "{after_ms} ms: the agent talks to nobody");
            }
        }
    }
}

#[test]
fn the_person_taking_the_call_as_the_turn_ends_never_shares_it_with_the_agent() {
    crate::test_support::isolated_env_test!();
    race_at_the_end_of_the_turn("answer");
}

#[test]
fn the_person_declining_the_call_as_the_turn_ends_leaves_no_card_and_no_silent_call() {
    crate::test_support::isolated_env_test!();
    race_at_the_end_of_the_turn("decline");
}

/// The modem refuses the agent's late answer once, and one more call without a number comes in meanwhile. It could be
/// the same call listed again, so it gets no card at first; it must ring as soon as the answer is over.
#[test]
fn a_third_call_during_the_agents_late_answer_rings_once_that_answer_is_over() {
    crate::test_support::isolated_env_test!();
    let rig = just_off_a_call();
    let state = rig.harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    rig.ring("+12025550166");
    rig.answer_card("incoming_call", "agent_answers");
    assert_the_waiting_card(&rig);
    let tries = modem.accept_history().len();
    modem.refuse_accepts([crate::calls::modem::AcceptRefusal {
        ends_entry: true,
        lists: vec!["+12025550166".into()],
    }]);
    end_the_agents_turn(&rig);
    rig.until("the refused answer", || {
        modem.accept_history().len() == tries + 1
    });
    modem.simulate_incoming_call("0", "").unwrap();
    rig.signal(ModemSignal::Calls);
    assert!(state.calls().has_held_back());
    assert_the_agent_answers(&rig, "+12025550166");
    rig.until("the third call rings", || {
        rig.open_calls()
            .iter()
            .any(|call| call.state == CallState::RingingIn)
    });
}

fn call_agent_has_running_turn(rig: &Rig) -> bool {
    rig.harness.with_app(|app| {
        app.sessions()
            .get_session(&rig.session_id)
            .ok()
            .and_then(|session| session.active_prompt_for_agent(&rig.agent_id).cloned())
            .is_some()
    })
}

/// Row 2487: declining while `answer_by_agent` is still opening voice must hang up immediately
/// (without waiting for slow voice setup), hang up the modem exactly once, and never submit an
/// orphaned call-agent turn that blocks the next call.
#[test]
fn row_2487_declining_while_agent_opens_voice_hangs_up_once_at_once_with_no_orphan_turn() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-row-2487-decline-slow-voice");
    let state = rig.harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    let voice = state.calls().test_voice();
    let (entered, release) = voice.pause_next_open();
    let hangups_before = modem.hangup_history().len();
    let spoken_before = rig.spoken().len();

    let ringing = rig.ring("+12025550191");
    rig.answer_card("incoming_call", "agent_answers");
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("answer_by_agent enters open_parts after modem accept");

    // Decline while `open_parts` is still blocked: must complete immediately without waiting for `release`.
    let started = Instant::now();
    rig.call(CallCommand::Decline {
        call_id: ringing.call_id.clone(),
    });
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "decline must not wait for slow open_voice ({:?})",
        started.elapsed()
    );
    assert!(rig.open_calls().is_empty());

    drop(release);
    wait(&rig, Duration::from_millis(200));

    assert_eq!(
        modem.hangup_history().len(),
        hangups_before + 1,
        "line must be hung up exactly once"
    );
    assert_eq!(rig.spoken().len(), spoken_before, "agent must not speak");
    assert!(!state.calls().agent_on_call());
    assert!(
        !call_agent_has_running_turn(&rig),
        "declined call must leave no running call-agent turn"
    );

    // Next call must be answered by the agent immediately without waiting 8s or hitting call_agent_unavailable.
    let next = agent_on_a_call(&rig, "+12025550192");
    the_caller_hangs_up(&rig, &next);
    end_the_agents_turn(&rig);
}

/// Row 2487: whether `open_voice` fails on its own or fails while the person declines, the modem
/// line is hung up exactly once and no orphaned call-agent turn is left behind.
#[test]
fn row_2487_declining_when_open_voice_fails_hangs_up_exactly_once_with_no_orphan_turn() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-row-2487-open-voice-fail");
    let state = rig.harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    let voice = state.calls().test_voice();

    // Case 1: open_voice fails with no decline -> modem hung up exactly once so caller never hears silence.
    let (entered1, release1) = voice.pause_and_fail_next_open("broken audio");
    let hangups_before_1 = modem.hangup_history().len();
    rig.ring("+12025550193");
    rig.answer_card("incoming_call", "agent_answers");
    entered1
        .recv_timeout(Duration::from_secs(5))
        .expect("enters open_parts");
    drop(release1);
    rig.until("failed-voice call hung up", || {
        modem.hangup_history().len() == hangups_before_1 + 1 && rig.open_calls().is_empty()
    });
    wait(&rig, Duration::from_millis(150));
    assert_eq!(
        modem.hangup_history().len(),
        hangups_before_1 + 1,
        "failed open_voice must hang up exactly once"
    );
    assert!(!call_agent_has_running_turn(&rig));

    // Case 2: person declines as open_voice fails -> still hung up exactly once (never 0 and never 2).
    let (entered2, release2) = voice.pause_and_fail_next_open("broken audio");
    let hangups_before_2 = modem.hangup_history().len();
    let ringing2 = rig.ring("+12025550194");
    rig.answer_card("incoming_call", "agent_answers");
    entered2
        .recv_timeout(Duration::from_secs(5))
        .expect("enters open_parts");
    // Release failure and decline together.
    let calls_for_decline = state.calls().clone();
    let call_id2 = ringing2.call_id.clone();
    rig.harness.block_on_test_task(async move {
        let decline_task = tokio::spawn(async move {
            calls_for_decline
                .decline(
                    &call_id2,
                    crate::local::CallActor::Person {
                        client: "test".into(),
                    },
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(release2);
        let _ = decline_task.await;
    });
    rig.until("declined failed-voice call gone", || {
        rig.open_calls().is_empty()
    });
    wait(&rig, Duration::from_millis(150));
    assert_eq!(
        modem.hangup_history().len(),
        hangups_before_2 + 1,
        "decline + failed open_voice must hang up exactly once"
    );
    assert!(!state.calls().agent_on_call());
    assert!(!call_agent_has_running_turn(&rig));

    let next = agent_on_a_call(&rig, "+12025550195");
    the_caller_hangs_up(&rig, &next);
    end_the_agents_turn(&rig);
}

/// Row 2487 sister case: the far side hangs up while the agent is opening voice. No active call,
/// no extra modem hang-up, and no orphaned call-agent turn may remain.
#[test]
fn row_2487_far_side_hangup_while_agent_opens_voice_leaves_no_active_call_and_no_orphan_turn() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-row-2487-remote-hangup");
    let state = rig.harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    let voice = state.calls().test_voice();
    let (entered, release) = voice.pause_next_open();
    let hangups_before = modem.hangup_history().len();

    let ringing = rig.ring("+12025550196");
    let (modem_id, modem_call_id) = state.calls().modem_identity(&ringing.call_id).unwrap();
    rig.answer_card("incoming_call", "agent_answers");
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("enters open_parts");

    modem.remote_hangup(&modem_id, &modem_call_id).unwrap();
    rig.signal(ModemSignal::Calls);
    drop(release);

    rig.until("remote-ended call cleared", || rig.open_calls().is_empty());
    wait(&rig, Duration::from_millis(200));
    assert_eq!(
        modem.hangup_history().len(),
        hangups_before,
        "far side already hung up: kernel must not send an extra hang-up"
    );
    assert!(!state.calls().agent_on_call());
    assert!(
        !call_agent_has_running_turn(&rig),
        "far-side hangup during answer must leave no running call-agent turn"
    );

    let next = agent_on_a_call(&rig, "+12025550197");
    the_caller_hangs_up(&rig, &next);
    end_the_agents_turn(&rig);
}

/// Row 2487 sister case: the person answers or takes over the call while the agent is opening
/// voice. The person gets the call at once with no agent greeting and no orphaned call-agent turn.
#[test]
fn row_2487_person_answering_or_taking_over_while_agent_opens_voice_leaves_no_orphan_turn() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-row-2487-person-take-over");
    let state = rig.harness.runtime_state();
    let voice = state.calls().test_voice();

    for (idx, use_take_over) in [false, true].into_iter().enumerate() {
        let (entered, release) = voice.pause_next_open();
        let spoken_before = rig.spoken().len();
        let ringing = rig.ring(&format!("+1202555018{idx}"));
        rig.answer_card("incoming_call", "agent_answers");
        entered
            .recv_timeout(Duration::from_secs(5))
            .expect("enters open_parts");

        let started = Instant::now();
        let command = if use_take_over {
            CallCommand::TakeOver {
                call_id: ringing.call_id.clone(),
            }
        } else {
            CallCommand::Answer {
                call_id: ringing.call_id.clone(),
                handler: CallHandlerChoice::Person,
            }
        };
        rig.call(command);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "person take-over must not wait for slow open_voice ({:?})",
            started.elapsed()
        );
        drop(release);
        wait(&rig, Duration::from_millis(200));

        let open = rig.open_calls();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].state, CallState::Active);
        assert_eq!(open[0].handler, CallHandler::Person);
        assert!(
            rig.card("incoming_call").is_none(),
            "PERSON_TOOK_OVER must never re-raise an incoming_call card"
        );
        assert!(!state.calls().agent_on_call());
        assert_eq!(rig.spoken().len(), spoken_before, "agent must not speak");
        assert!(
            !call_agent_has_running_turn(&rig),
            "person take-over during answer must leave no running call-agent turn"
        );
        the_caller_hangs_up(&rig, &ringing);
    }

    let next = agent_on_a_call(&rig, "+12025550198");
    the_caller_hangs_up(&rig, &next);
    end_the_agents_turn(&rig);
}

/// Row 2487 remote take-over case: when a remote client takes over while `kit.open` is still
/// running on a blocking thread, `take_over_for_remote` waits for the cancelled `kit.open` to
/// finish and drop its streams before opening remote audio on the same live bridge handle.
#[test]
fn row_2487_remote_take_over_waits_for_cancelled_voice_open_before_opening_streams() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-row-2487-remote-take-over");
    let state = rig.harness.runtime_state();
    let voice = state.calls().test_voice();
    let (entered, release) = voice.pause_next_open();
    let spoken_before = rig.spoken().len();

    let ringing = rig.ring("+12025550199");
    rig.answer_card("incoming_call", "agent_answers");
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("enters open_parts");

    let calls = state.calls().clone();
    let call_id = ringing.call_id.clone();
    let taken = rig.harness.block_on_test_task(async move {
        let mut take_over = tokio::spawn(async move {
            calls
                .take_over_for_remote(
                    &call_id,
                    crate::local::CallActor::Person {
                        client: "remote-test".into(),
                    },
                )
                .await
        });
        // While `kit.open` still holds the blocking worker, remote take-over must not open streams concurrently.
        assert!(
            tokio::time::timeout(Duration::from_millis(120), &mut take_over)
                .await
                .is_err(),
            "take_over_for_remote must wait for cancelled kit.open to drop its streams"
        );
        drop(release);
        tokio::time::timeout(Duration::from_secs(5), take_over)
            .await
            .expect("take_over_for_remote finishes once kit.open exits")
            .expect("task join")
            .expect("take_over_for_remote succeeds")
    });

    wait(&rig, Duration::from_millis(150));
    assert_eq!(taken.state, CallState::Active);
    assert_eq!(taken.handler, CallHandler::Person);
    assert!(matches!(
        taken.audio_owner,
        Some(crate::local::CallAudioOwner::Remote { .. })
    ));
    assert!(
        rig.card("incoming_call").is_none(),
        "remote take-over must never re-raise an incoming_call card"
    );
    assert!(!state.calls().agent_on_call());
    assert_eq!(rig.spoken().len(), spoken_before, "agent must not speak");
    assert!(
        !call_agent_has_running_turn(&rig),
        "remote take-over during answer must leave no running call-agent turn"
    );
    the_caller_hangs_up(&rig, &ringing);
}
