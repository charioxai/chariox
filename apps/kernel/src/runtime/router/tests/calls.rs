// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1029 cells 1, 16 and 18 through the kernel's entry points: the watcher's reconcile after a ModemManager
//! signal, the ringing card on the Inbox every client of the owner reads, `Call` requests and the call history.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::calls::watcher::ModemSignal;
use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    CallActor, CallAudioOwner, CallCommand, CallEndReason, CallHandler, CallHandlerChoice,
    CallModemState, CallRequest, CallResult, CallSnapshot, CallState, CallVoiceMode,
    GetPersonInboxRequest, LocalDaemonRequest, LocalDaemonResponse, PersonInboxCardBody,
    RespondToInteractionRequest,
};
use crate::runtime::command::KernelCaller;
use crate::session::RuntimeInteraction;

fn client(name: &str) -> KernelCaller {
    let mut caller = KernelCaller::default()
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    caller.client_id = Some(name.into());
    caller
}

fn call(harness: &LocalRouterTestHarness, client_name: &str, command: CallCommand) -> CallResult {
    try_call(harness, client_name, command).expect("call request")
}

fn try_call(
    harness: &LocalRouterTestHarness,
    client_name: &str,
    command: CallCommand,
) -> Result<CallResult, crate::error::DaemonError> {
    match harness.dispatch_with_caller(
        LocalDaemonRequest::Call(CallRequest { command }),
        client(client_name),
    )? {
        LocalDaemonResponse::Call { result } => Ok(result),
        other => panic!("unexpected response {other:?}"),
    }
}

fn open_calls(harness: &LocalRouterTestHarness) -> Vec<CallSnapshot> {
    match call(harness, "laptop", CallCommand::Status) {
        CallResult::Status { status } => status
            .open_calls
            .into_iter()
            .map(|open| open.call)
            .collect(),
        other => panic!("unexpected {other:?}"),
    }
}

fn ringing_cards(
    harness: &LocalRouterTestHarness,
    client_name: &str,
) -> Vec<(String, RuntimeInteraction)> {
    let LocalDaemonResponse::PersonInbox { cards, .. } = harness
        .dispatch_with_caller(
            LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
            client(client_name),
        )
        .expect("inbox")
    else {
        panic!("unexpected inbox response");
    };
    cards
        .into_iter()
        .filter_map(|card| match card.body {
            PersonInboxCardBody::NeedsYou { interaction }
                if interaction.card_type() == "incoming_call" =>
            {
                Some((card.session_id, *interaction))
            }
            _ => None,
        })
        .collect()
}

fn wait_until(harness: &LocalRouterTestHarness, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        harness.block_on_test_task(async { tokio::time::sleep(Duration::from_millis(20)).await });
    }
}

fn signal(harness: &LocalRouterTestHarness, signal: ModemSignal) {
    let state = harness.runtime_state();
    harness.block_on_test_task(async move { state.reconcile_calls(signal).await });
}

#[test]
fn row_1876_a_modem_that_did_not_answer_in_time_is_looked_for_again() {
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let changes = state.calls().changes();
    let (modem, _) = state.calls().test_parts();
    // A call rings while ModemManager is still too busy to list its modem, and no signal follows.
    modem.simulate_incoming_call("0", "").unwrap();
    modem.simulate_unanswered_lists(2);
    let watcher = state.clone();
    harness.block_on_test_task(async move {
        drop(tokio::spawn(async move {
            watcher.repeat_failed_modem_searches().await
        }));
    });
    signal(&harness, ModemSignal::Modems);
    assert_eq!(state.calls().modem_state(), CallModemState::NoModem);
    let seen = changes.sequence();
    wait_until(&harness, "the ringing card", || {
        !ringing_cards(&harness, "phone").is_empty()
    });
    assert!(changes.sequence() > seen, "an open page hears of the modem");
    assert!(matches!(
        state.calls().modem_state(),
        CallModemState::Watching { .. }
    ));
}

fn audio_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| matches!(ext, "wav" | "pcm" | "raw" | "ogg" | "opus" | "mp3"))
            {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn ringing_card_prefers_the_contacts_name_and_handles_withheld_numbers() {
    for (number, name, title) in [
        ("+491705550101", Some("Anna"), "Anna"),
        ("", None, "Unknown caller"),
    ] {
        let harness = LocalRouterTestHarness::new();
        let state = harness.runtime_state();
        signal(&harness, ModemSignal::Modems);
        state
            .calls()
            .test_parts()
            .0
            .simulate_incoming_call("0", number)
            .unwrap();
        harness.block_on_test_task(async {
            let mut changed = state.calls().reconcile(720).await.unwrap();
            changed[0].contact_name = name.map(str::to_owned);
            state.publish_calls(changed).await;
        });
        wait_until(&harness, "the ringing card", || {
            !ringing_cards(&harness, "phone").is_empty()
        });
        let (_, card) = ringing_cards(&harness, "phone").remove(0);
        assert_eq!(card.title(), Some(title));
        assert_eq!(card.message(), "Incoming call");
        assert_eq!(
            serde_json::json!(card)["call"],
            serde_json::json!({
                "number": (!number.is_empty()).then_some(number),
                "contact_name": name,
                "machine_id": "machine-test",
                "machine_name": null,
                "agent_unavailable": {
                    "reason": "Choose a call agent in Phone settings.",
                    "remedy": "call_agent"
                }
            })
        );
    }
}

const ANNA: &str = "+491705550101";

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn anna() -> crate::person_contacts::ShownContacts {
    crate::person_contacts::ShownContacts::of_test_contacts(vec![(
        "anna",
        crate::local::ContactDetails {
            name: "Anna".into(),
            phones: vec![crate::local::ContactPhone {
                number: ANNA.into(),
                label: None,
            }],
            ..Default::default()
        },
    )])
}

/// A call rings: its modem id and its card.
fn ring(harness: &LocalRouterTestHarness, number: &str) -> (String, String, RuntimeInteraction) {
    let (modem, _) = harness.runtime_state().calls().test_parts();
    let incoming = modem.simulate_incoming_call("0", number).unwrap();
    signal(harness, ModemSignal::Calls);
    wait_until(harness, "the ringing card", || {
        !ringing_cards(harness, "phone").is_empty()
    });
    let (scope, card) = ringing_cards(harness, "phone").remove(0);
    (incoming.id, scope, card)
}

fn tap(harness: &LocalRouterTestHarness, scope: &str, card: &RuntimeInteraction, choice: &str) {
    harness
        .dispatch_with_caller(
            LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                session_id: scope.into(),
                interaction_id: card.id().into(),
                choice_id: choice.into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            }),
            client("phone"),
        )
        .expect("a tap on the ringing card");
}

fn settle(harness: &LocalRouterTestHarness) {
    harness.block_on_test_task(async { tokio::time::sleep(Duration::from_millis(100)).await });
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn row_1546_the_card_rings_before_the_address_book_answers_and_then_only_gets_the_name() {
    let harness = LocalRouterTestHarness::new();
    signal(&harness, ModemSignal::Modems);
    let book = harness.runtime_state().hold_test_contacts();
    let from = Instant::now();
    let (modem_call, _, card) = ring(&harness, ANNA);
    assert!(
        from.elapsed() < Duration::from_millis(500),
        "the card waited {:?} for the address book",
        from.elapsed()
    );
    assert_eq!(card.title(), Some(ANNA));

    // Longer than the bound of a lookup that holds something back: the late name still counts.
    harness.block_on_test_task(async { tokio::time::sleep(Duration::from_millis(900)).await });
    book.send_replace(Some(Arc::new(anna())));
    wait_until(&harness, "the name on the card", || {
        ringing_cards(&harness, "phone")[0].1.title() == Some("Anna")
    });
    let cards = ringing_cards(&harness, "phone");
    assert_eq!(cards.len(), 1);
    let mut before = serde_json::json!(card);
    before["title"] = "Anna".into();
    before["call"]["contact_name"] = "Anna".into();
    assert_eq!(
        serde_json::json!(cards[0].1),
        before,
        "nothing but the name changed"
    );
    assert_eq!(
        open_calls(&harness)[0].contact_name.as_deref(),
        Some("Anna")
    );

    let (modem, _) = harness.runtime_state().calls().test_parts();
    modem.remote_hangup("0", &modem_call).unwrap();
    signal(&harness, ModemSignal::Calls);
    let CallResult::History { calls } = call(
        &harness,
        "phone",
        CallCommand::History {
            before_ms: None,
            limit: 10,
        },
    ) else {
        panic!("history");
    };
    assert_eq!(calls[0].contact_name.as_deref(), Some("Anna"));
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn row_1546_a_card_answered_or_declined_before_with_or_after_the_name_stays_closed() {
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    for round in 0..24 {
        let (choice, order) = (["answer", "decline"][round % 2], round / 2 % 3);
        let book = state.hold_test_contacts();
        let (modem_call, scope, card) = ring(&harness, ANNA);
        let named = || book.send_replace(Some(Arc::new(anna())));
        match order {
            0 => {
                tap(&harness, &scope, &card, choice);
                named();
            }
            1 => {
                named();
                tap(&harness, &scope, &card, choice);
            }
            _ => {
                named();
                wait_until(&harness, "the name on the card", || {
                    ringing_cards(&harness, "phone")[0].1.title() == Some("Anna")
                });
                tap(&harness, &scope, &card, choice);
            }
        }
        wait_until(&harness, "the tap's result", || {
            match open_calls(&harness).first() {
                Some(call) => choice == "answer" && call.state == CallState::Active,
                None => choice == "decline",
            }
        });
        settle(&harness);
        assert!(
            ringing_cards(&harness, "phone").is_empty(),
            "{choice} in order {order}: the card came back"
        );
        if choice == "answer" {
            assert_eq!(open_calls(&harness)[0].state, CallState::Active);
            assert_eq!(
                open_calls(&harness)[0].contact_name.as_deref(),
                Some("Anna")
            );
            modem.remote_hangup("0", &modem_call).unwrap();
            signal(&harness, ModemSignal::Calls);
        }
        assert!(open_calls(&harness).is_empty());
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn row_1546_a_call_that_ended_before_the_name_stays_ended_and_its_card_closed() {
    let harness = LocalRouterTestHarness::new();
    signal(&harness, ModemSignal::Modems);
    let book = harness.runtime_state().hold_test_contacts();
    let (modem_call, ..) = ring(&harness, ANNA);
    let (modem, _) = harness.runtime_state().calls().test_parts();
    modem.remote_hangup("0", &modem_call).unwrap();
    signal(&harness, ModemSignal::Calls);
    book.send_replace(Some(Arc::new(anna())));
    settle(&harness);
    assert!(ringing_cards(&harness, "phone").is_empty());
    assert!(open_calls(&harness).is_empty());
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn row_1546_an_address_book_that_failed_is_asked_again_and_an_unknown_caller_only_once() {
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    signal(&harness, ModemSignal::Modems);
    drop(state.hold_test_contacts());
    let (_, scope, card) = ring(&harness, ANNA);
    settle(&harness);
    assert_eq!(ringing_cards(&harness, "phone")[0].1.title(), Some(ANNA));
    state.set_test_contacts(anna());
    tap(&harness, &scope, &card, "answer");
    wait_until(&harness, "the name on the answered call", || {
        open_calls(&harness)[0].contact_name.as_deref() == Some("Anna")
    });
    let answered = open_calls(&harness).remove(0);
    call(
        &harness,
        "phone",
        CallCommand::Hangup {
            call_id: answered.call_id,
        },
    );

    let (_, _, unknown) = ring(&harness, "+491709999999");
    settle(&harness);
    assert_eq!(
        serde_json::json!(ringing_cards(&harness, "phone")[0].1),
        serde_json::json!(unknown)
    );
    assert!(!state
        .calls()
        .begin_contact_lookup(&open_calls(&harness)[0].call_id));
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn row_1546_a_blocked_number_never_rings_while_the_address_book_is_silent() {
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    signal(&harness, ModemSignal::Modems);
    let mut policy = state.calls().policy();
    policy.blocked_numbers = vec![ANNA.into()];
    state.calls().update_policy(policy).unwrap();
    let book = state.hold_test_contacts();
    let (modem, _) = state.calls().test_parts();
    let blocked = modem.simulate_incoming_call("0", ANNA).unwrap();
    signal(&harness, ModemSignal::Calls);
    book.send_replace(Some(Arc::new(anna())));
    settle(&harness);
    assert!(ringing_cards(&harness, "phone").is_empty());
    assert!(open_calls(&harness).is_empty());
    assert_eq!(
        modem.get_call("0", &blocked.id).unwrap().state,
        crate::calls::ModemCallState::Terminated
    );
}

fn choice_ids(card: &crate::session::RuntimeInteraction) -> Vec<&str> {
    card.choices().iter().map(|choice| choice.id()).collect()
}

#[test]
fn row_1801_without_a_call_agent_the_ringing_card_says_so_and_names_the_setting() {
    let harness = LocalRouterTestHarness::new();
    signal(&harness, ModemSignal::Modems);
    let (_, scope, card) = ring(&harness, ANNA);
    assert_eq!(card.message(), "Incoming call");
    assert_eq!(choice_ids(&card), ["answer", "decline"]);
    assert!(card.custom_choice().is_none(), "nothing to tell the agent");
    assert_eq!(
        card.call().unwrap().agent_unavailable,
        Some(crate::local::CallAgentUnavailable {
            reason: "Choose a call agent in Phone settings.".into(),
            remedy: Some(crate::local::CallAgentRemedy::CallAgent),
        })
    );
    // The locked screen says no more than that the agent cannot answer.
    let LocalDaemonResponse::PersonInbox { cards, .. } =
        crate::runtime::person_inbox::locked_call_inbox_response(
            &harness.runtime_state(),
            &client("phone"),
        )
        .unwrap()
    else {
        panic!("inbox");
    };
    let crate::local::PersonInboxCardBody::NeedsYou { interaction } = &cards[0].body else {
        panic!("ringing card");
    };
    assert_eq!(
        interaction.call().unwrap().agent_unavailable,
        Some(crate::local::CallAgentUnavailable {
            reason: "Your agent can’t answer this call.".into(),
            remedy: None,
        })
    );
    tap(&harness, &scope, &card, "answer");
    wait_until(&harness, "the answered call", || {
        open_calls(&harness)
            .first()
            .is_some_and(|call| call.state == CallState::Active)
    });
}

#[test]
fn row_1569_a_call_that_ended_during_a_failed_action_gets_no_card_again() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (modem_call, scope, card) = ring(&harness, ANNA);
    // The caller hangs up; the modem's own signal finds the call busy, as while an agent connects.
    modem.remote_hangup("0", &modem_call).unwrap();
    tap(&harness, &scope, &card, "answer");
    wait_until(&harness, "the end of the call", || {
        open_calls(&harness).is_empty()
    });
    settle(&harness);
    assert!(
        ringing_cards(&harness, "phone").is_empty(),
        "a call that is over has no card"
    );
}

/// The modem refuses `times` answers in a row and lists the ringing call again as a new one each time.
fn refuse_answers(harness: &LocalRouterTestHarness, times: usize) {
    let (modem, _) = harness.runtime_state().calls().test_parts();
    modem.refuse_accepts((0..times).map(|_| crate::calls::modem::AcceptRefusal {
        ends_entry: true,
        lists: vec![ANNA.into()],
    }));
}

#[test]
fn row_1794_an_answer_the_modem_refuses_once_answers_the_same_call_without_a_second_card() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (_, scope, card) = ring(&harness, ANNA);
    let call_id = open_calls(&harness).remove(0).call_id;
    refuse_answers(&harness, 1);

    tap(&harness, &scope, &card, "answer");
    wait_until(&harness, "the refused answer", || {
        modem.accept_history().len() == 1
    });
    // ModemManager's signals of the ended and the new entry arrive while the answer still runs.
    signal(&harness, ModemSignal::Calls);
    assert!(
        ringing_cards(&harness, "phone").is_empty(),
        "the call listed again has no card of its own"
    );
    wait_until(&harness, "the answered call", || {
        open_calls(&harness)
            .iter()
            .any(|call| call.state == CallState::Active)
    });
    settle(&harness);

    let open = open_calls(&harness);
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].call_id, call_id);
    assert_eq!(modem.accept_history().len(), 2);
    assert!(ringing_cards(&harness, "phone").is_empty());
}

#[test]
fn row_1794_an_answer_the_modem_keeps_refusing_leaves_the_card_with_plain_words_and_a_working_button(
) {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (_, scope, card) = ring(&harness, ANNA);
    refuse_answers(&harness, 2);

    tap(&harness, &scope, &card, "answer");
    wait_until(&harness, "the card with the reason", || {
        ringing_cards(&harness, "phone")
            .iter()
            .any(|(_, card)| card.message().contains("Could not answer the call"))
    });
    settle(&harness);
    let mut cards = ringing_cards(&harness, "phone");
    assert_eq!(cards.len(), 1, "one card for the one call");
    let (scope, again) = cards.remove(0);
    assert_eq!(again.id(), card.id(), "the same card");
    assert_eq!(modem.accept_history().len(), 2);

    tap(&harness, &scope, &again, "answer");
    wait_until(&harness, "the answered call", || {
        open_calls(&harness)
            .iter()
            .any(|call| call.state == CallState::Active)
    });
    assert_eq!(modem.accept_history().len(), 3);
    assert_eq!(open_calls(&harness).len(), 1);
}

#[test]
fn row_1794_a_call_held_back_during_an_answer_rings_when_the_answer_failed() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (_, _, _) = ring(&harness, ANNA);
    let call_id = open_calls(&harness).remove(0).call_id;
    // Two calls of the same number cannot be told apart: neither is answered.
    modem.refuse_accepts([crate::calls::modem::AcceptRefusal {
        ends_entry: true,
        lists: vec![ANNA.into(), ANNA.into()],
    }]);

    // Not from the card: the command itself has to look at the modem again.
    try_call(
        &harness,
        "phone",
        CallCommand::Answer {
            call_id,
            handler: CallHandlerChoice::Person,
        },
    )
    .unwrap_err();

    wait_until(&harness, "a card for each call that rings", || {
        ringing_cards(&harness, "phone").len() == 2
    });
    assert_eq!(modem.accept_history().len(), 1);
}

/// One more call, without a number, while the answer of the first one still runs. Returns its modem call id.
fn ring_during_the_answer(harness: &LocalRouterTestHarness) -> String {
    let (modem, _) = harness.runtime_state().calls().test_parts();
    wait_until(harness, "the refused answer", || {
        modem.accept_history().len() == 1
    });
    let second = modem.simulate_incoming_call("0", "").unwrap();
    signal(harness, ModemSignal::Calls);
    assert!(
        ringing_cards(harness, "phone").is_empty(),
        "it might be the answered call, listed again before its number is known"
    );
    second.id
}

/// The first call is answered and a second one rings, with no further signal from ModemManager.
fn assert_the_second_call_rings(harness: &LocalRouterTestHarness, first: &str) {
    wait_until(harness, "the card of the second call", || {
        ringing_cards(harness, "phone").len() == 1
    });
    let open = open_calls(harness);
    assert_eq!(open.len(), 2, "{open:?}");
    for call in open {
        let state = if call.call_id == first {
            CallState::Active
        } else {
            CallState::RingingIn
        };
        assert_eq!(call.state, state, "{call:?}");
    }
}

#[test]
fn row_1794_a_second_call_during_an_answer_from_the_card_rings_once_the_first_is_answered() {
    let harness = LocalRouterTestHarness::new();
    signal(&harness, ModemSignal::Modems);
    let (_, scope, card) = ring(&harness, ANNA);
    let first = open_calls(&harness).remove(0).call_id;
    refuse_answers(&harness, 1);

    tap(&harness, &scope, &card, "answer");
    ring_during_the_answer(&harness);

    assert_the_second_call_rings(&harness, &first);
}

#[test]
fn row_1794_a_second_call_during_an_answer_by_command_rings_once_the_first_is_answered() {
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (_, _, _) = ring(&harness, ANNA);
    let first = open_calls(&harness).remove(0).call_id;
    refuse_answers(&harness, 1);

    // The second call and its signal arrive while the command runs.
    let second = harness.runtime_state();
    let ringing = harness.spawn_test_task(async move {
        while modem.accept_history().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        modem.simulate_incoming_call("0", "").unwrap();
        second.reconcile_calls(ModemSignal::Calls).await;
        assert!(second.calls().has_held_back());
    });
    call(
        &harness,
        "phone",
        CallCommand::Answer {
            call_id: first.clone(),
            handler: CallHandlerChoice::Person,
        },
    );
    harness.block_on_test_task(ringing).unwrap();

    assert_the_second_call_rings(&harness, &first);
}

fn ended_calls(harness: &LocalRouterTestHarness, reason: CallEndReason) -> Vec<CallSnapshot> {
    let CallResult::History { calls } = call(
        harness,
        "phone",
        CallCommand::History {
            before_ms: None,
            limit: 10,
        },
    ) else {
        panic!("history");
    };
    calls
        .into_iter()
        .filter(|call| call.state == CallState::Ended { reason })
        .collect()
}

#[test]
fn row_1794_a_second_call_the_policy_declines_is_not_listed_as_missed() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    call(
        &harness,
        "phone",
        CallCommand::SetPolicy {
            policy: crate::calls::CallPolicy {
                inbound_mode: crate::calls::InboundCallMode::AutoAnswerAllowed,
                allowed_numbers: vec![ANNA.into()],
                ..Default::default()
            },
        },
    );
    // Without a call agent the allowed caller rings for the person; one without a number is declined.
    let (_, scope, card) = ring(&harness, ANNA);
    refuse_answers(&harness, 1);

    tap(&harness, &scope, &card, "answer");
    let second = ring_during_the_answer(&harness);
    modem.remote_hangup("0", &second).unwrap();

    wait_until(&harness, "the declined call", || {
        ended_calls(&harness, CallEndReason::DeclinedByPolicy).len() == 1
    });
    assert!(ended_calls(&harness, CallEndReason::Missed).is_empty());
    assert_eq!(open_calls(&harness).len(), 1);
}

#[test]
fn row_1794_a_held_back_caller_who_got_a_card_during_the_answer_has_one_entry_in_the_list() {
    const BERT: &str = "+491705550102";
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (_, scope, card) = ring(&harness, ANNA);
    let first = open_calls(&harness).remove(0).call_id;
    // Anna's call is listed again only at the end: her answer looks for it all the while.
    modem.refuse_accepts([crate::calls::modem::AcceptRefusal {
        ends_entry: true,
        lists: vec![],
    }]);

    tap(&harness, &scope, &card, "answer");
    let second = ring_during_the_answer(&harness);
    modem.set_call_number("0", &second, BERT);
    signal(&harness, ModemSignal::Calls);
    wait_until(&harness, "the card of the second call", || {
        ringing_cards(&harness, "phone").len() == 1
    });
    modem.remote_hangup("0", &second).unwrap();
    signal(&harness, ModemSignal::Calls);
    modem.simulate_incoming_call("0", ANNA).unwrap();
    wait_until(&harness, "the answered call", || {
        open_calls(&harness)
            .iter()
            .any(|call| call.call_id == first && call.state == CallState::Active)
    });
    settle(&harness);
    signal(&harness, ModemSignal::Calls);

    let missed = ended_calls(&harness, CallEndReason::Missed);
    assert_eq!(missed.len(), 1, "one entry: {missed:?}");
    assert_eq!(missed[0].number.as_deref(), Some(BERT));
    assert_eq!(open_calls(&harness).len(), 1);
}

#[test]
fn row_1794_a_second_call_that_ended_during_an_answer_is_listed_as_missed() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (_, scope, card) = ring(&harness, ANNA);
    let first = open_calls(&harness).remove(0).call_id;
    refuse_answers(&harness, 1);

    tap(&harness, &scope, &card, "answer");
    let second = ring_during_the_answer(&harness);
    modem.remote_hangup("0", &second).unwrap();
    signal(&harness, ModemSignal::Calls);

    let missed = || ended_calls(&harness, CallEndReason::Missed);
    wait_until(&harness, "the missed call", || missed().len() == 1);
    assert_ne!(missed()[0].call_id, first);
    settle(&harness);
    signal(&harness, ModemSignal::Calls);
    assert_eq!(missed().len(), 1, "listed once");
    let open = open_calls(&harness);
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].call_id, first);
    assert_eq!(open[0].state, CallState::Active);
}

#[test]
fn ringing_card_info_log_traces_the_winning_choice_and_external_closures_without_contact_data() {
    crate::test_support::isolated_env_test!();
    let path = crate::logging::init_process_logger("calls-test").unwrap();
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let (modem, _) = state.calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let records = || {
        drop(crate::logging::ProcessLogGuard);
        std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|row| row["component"] == "calls.card" && row["level"] == "info")
            .collect::<Vec<_>>()
    };
    for (action, reason) in [
        ("answer", "answered"),
        ("decline", "declined"),
        ("elsewhere", "answered_elsewhere"),
        ("direct_decline", "declined"),
        ("ended", "call_ended"),
    ] {
        let incoming = modem.simulate_incoming_call("0", "+491705550101").unwrap();
        let id = harness.block_on_test_task(async {
            let mut changed = state.calls().reconcile(720).await.unwrap();
            changed[0].contact_name = Some("Private Contact".into());
            let id = changed[0].call_id.clone();
            state.publish_calls(changed).await;
            id
        });
        wait_until(&harness, "ringing card", || {
            !ringing_cards(&harness, "phone").is_empty()
        });
        let (scope, card) = ringing_cards(&harness, "phone").remove(0);
        assert_eq!(card.title(), Some("Private Contact"));
        let explicit = matches!(action, "answer" | "decline");
        if explicit {
            let request = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                session_id: scope,
                interaction_id: card.id().into(),
                choice_id: action.into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            });
            let mut caller = client("private-client-id");
            if action == "decline" {
                caller.caller_kind = crate::runtime::command::KernelCallerKind::RemoteClient;
            }
            harness.dispatch_with_caller(request, caller).unwrap();
        } else if action == "ended" {
            modem.remote_hangup("0", &incoming.id).unwrap();
            signal(&harness, ModemSignal::Calls);
        } else {
            let command = if action == "direct_decline" {
                CallCommand::Decline {
                    call_id: id.clone(),
                }
            } else {
                CallCommand::Answer {
                    call_id: id.clone(),
                    handler: CallHandlerChoice::Person,
                }
            };
            call(&harness, "phone", command);
        }
        wait_until(&harness, "the card closure log", || {
            records()
                .iter()
                .any(|row| row["call_id"] == id && row["message"] == "incoming_call closed")
        });
        let rows: Vec<_> = records()
            .into_iter()
            .filter(|row| row["call_id"] == id)
            .collect();
        let first = &rows[..if explicit { 3 } else { 2 }];
        assert_eq!(first[0]["message"], "incoming_call raised");
        if explicit {
            assert_eq!(first[1]["message"], "incoming_call choice taken");
            assert_eq!(first[1]["choice"], action);
            assert_eq!(
                first[1]["client_class"],
                if action == "decline" {
                    "remote_client"
                } else {
                    "local_client"
                }
            );
        }
        assert_eq!(first.last().unwrap()["message"], "incoming_call closed");
        assert_eq!(first.last().unwrap()["reason"], reason);
        assert!(rows.iter().all(|row| row["card_id"] == card.id()));
        if state.calls().open_call(&id).is_some() {
            modem.remote_hangup("0", &incoming.id).unwrap();
            signal(&harness, ModemSignal::Calls);
        }
    }
    let log = serde_json::json!(records()).to_string();
    for private in ["491705550101", "Private Contact", "private-client-id"] {
        assert!(!log.contains(private), "private call data in the card log");
    }
}

#[test]
fn row_1546_the_first_drawn_ringing_screen_of_each_call_is_logged_once_with_its_time() {
    crate::test_support::isolated_env_test!();
    let path = crate::logging::init_process_logger("calls-test").unwrap();
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    signal(&harness, ModemSignal::Modems);
    let drawn = || {
        drop(crate::logging::ProcessLogGuard);
        std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|row| row["message"] == "incoming_call drawn")
            .collect::<Vec<_>>()
    };

    let call_of = |card: &RuntimeInteraction| {
        let call_id = card.id().strip_prefix("call-ring-").unwrap();
        call_id.to_owned()
    };
    let (_, scope, card) = ring(&harness, "+491705550101");
    let call_id = call_of(&card);
    for other in ["call-ring-another", call_id.as_str(), ""] {
        state.call_screen_drawn(other, 0);
    }
    assert!(drawn().is_empty(), "only the card of a ringing call counts");

    let before = crate::session::unix_epoch_ms();
    state.call_screen_drawn(card.id(), 40);
    let after = crate::session::unix_epoch_ms();
    // The page was loaded again while it rang.
    state.call_screen_drawn(card.id(), 0);
    let rows = drawn();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["component"], "calls.card");
    assert_eq!(rows[0]["call_id"], call_id);
    assert_eq!(rows[0]["card_id"], card.id());
    let at = rows[0]["drawn_at_ms"].as_u64().unwrap();
    assert!((before - 40..=after - 40).contains(&at));
    let started = state.calls().open_call(&call_id).unwrap().started_at_ms;
    assert_eq!(rows[0]["after_call_ms"], at.saturating_sub(started));
    assert!(!rows[0].to_string().contains("491705550101"));

    tap(&harness, &scope, &card, "decline");
    wait_until(&harness, "the call to end", || {
        ringing_cards(&harness, "phone").is_empty()
    });
    let (_, scope, card) = ring(&harness, "+491705550102");
    let second = call_of(&card);
    tap(&harness, &scope, &card, "decline");
    wait_until(&harness, "the second call to end", || {
        state.calls().open_call(&second).is_none()
    });
    state.call_screen_drawn(card.id(), 0);
    assert_eq!(drawn().len(), 1, "a call that ended first is not logged");
}

#[cfg(unix)]
#[test]
fn row_1546_the_display_program_is_told_once_which_call_has_its_screen_drawn() {
    crate::test_support::isolated_env_test!();
    // A socket's path must stay short under sun_path even when TMPDIR or the isolated test folder is long.
    let session = crate::test_support::TestSocketDirectory::new();
    std::env::set_var("XDG_RUNTIME_DIR", session.path());
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    signal(&harness, ModemSignal::Modems);
    let end = |scope: &str, card: &RuntimeInteraction| {
        tap(&harness, scope, card, "decline");
        wait_until(&harness, "the call to end", || {
            ringing_cards(&harness, "phone").is_empty()
        });
    };

    // No display program: nothing listens, and the call goes on.
    let (_, scope, card) = ring(&harness, "+491705550101");
    state.call_screen_drawn(card.id(), 0);
    end(&scope, &card);

    let path = session
        .path()
        .join(crate::calls::kiosk_screen::KIOSK_SCREEN_SOCKET);
    let display_program = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
    display_program.set_nonblocking(true).unwrap();
    let told = || {
        let mut message = [0; 128];
        let length = display_program.recv(&mut message).ok()?;
        Some(serde_json::from_slice::<serde_json::Value>(&message[..length]).unwrap())
    };
    let (modem_call_id, scope, card) = ring(&harness, "+491705550102");
    assert_eq!(told(), None, "a card is no drawn screen");
    state.call_screen_drawn("call-ring-another", 0);
    assert_eq!(told(), None);
    state.call_screen_drawn(card.id(), 0);
    state.call_screen_drawn(card.id(), 0);
    assert_eq!(told(), Some(serde_json::json!({ "drawn": modem_call_id })));
    assert_eq!(told(), None, "once for each call");
    end(&scope, &card);

    // Nobody reads any more: the kernel does not wait.
    let filler = std::os::unix::net::UnixDatagram::unbound().unwrap();
    filler.set_nonblocking(true).unwrap();
    while filler.send_to(b"0", &path).is_ok() {}
    let (_, _, card) = ring(&harness, "+491705550103");
    let started = Instant::now();
    state.call_screen_drawn(card.id(), 0);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn row_2352_the_display_programs_own_picture_knows_the_caller_and_its_buttons_do_what_the_page_does(
) {
    crate::test_support::isolated_env_test!();
    let session = tempfile::tempdir().unwrap();
    // A deeply nested test root can exceed the Unix socket path limit.
    let directory = std::fs::File::open(session.path()).unwrap();
    let runtime = std::path::PathBuf::from(format!(
        "/proc/self/fd/{}",
        std::os::fd::AsRawFd::as_raw_fd(&directory)
    ));
    std::env::set_var("XDG_RUNTIME_DIR", &runtime);
    let bind = |name: &str| {
        let socket = std::os::unix::net::UnixDatagram::bind(runtime.join(name)).unwrap();
        socket.set_nonblocking(true).unwrap();
        socket
    };
    // What a kernel that was killed leaves behind.
    drop(bind(crate::calls::kiosk_screen::KIOSK_PRESS_SOCKET));
    let display_program = bind(crate::calls::kiosk_screen::KIOSK_SCREEN_SOCKET);
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let (modem, bridge) = state.calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let follower = state.clone();
    let _following =
        harness.spawn_test_task(async move { follower.follow_display_program().await });
    // The last word on the calls that satisfies `wanted`.
    let told = |what: &str, wanted: &dyn Fn(&serde_json::Value) -> bool| {
        let mut calls = serde_json::Value::Null;
        wait_until(&harness, what, || {
            let mut message = [0; 1024];
            while let Ok(length) = display_program.recv(&mut message) {
                let word: serde_json::Value = serde_json::from_slice(&message[..length]).unwrap();
                calls = word["calls"].clone();
            }
            calls.is_array() && wanted(&calls)
        });
        calls
    };
    let press = |word: serde_json::Value| {
        display_program
            .send_to(
                word.to_string().as_bytes(),
                runtime.join(crate::calls::kiosk_screen::KIOSK_PRESS_SOCKET),
            )
            .unwrap();
    };

    // It may still remember a call of the kernel that ran before this one.
    told("that there is no call", &|calls| {
        calls.as_array().unwrap().is_empty()
    });

    let book = state.hold_test_contacts();
    let (modem_call, _, card) = ring(&harness, ANNA);
    let call_id = open_calls(&harness).remove(0).call_id;
    let first = told("the ringing call", &|calls| calls[0]["card"].is_string());
    assert_eq!(
        first,
        serde_json::json!([{
            "id": call_id, "modem_call": modem_call, "name": null, "number": ANNA,
            "card": card.message(), "answered_at_ms": null,
        }])
    );
    book.send_replace(Some(Arc::new(anna())));
    told("the name", &|calls| calls[0]["name"] == "Anna");

    // A display program that starts now asks for the calls, and a press on a call that is gone changes nothing.
    press("started".into());
    told("the call once more", &|calls| calls[0]["name"] == "Anna");
    press(serde_json::json!({ "answer": "no-such-call" }));
    told("the buttons back", &|calls| calls[0]["card"].is_string());

    // The modem refuses: the card is back and says so, and so do the buttons.
    refuse_answers(&harness, 2);
    press(serde_json::json!({ "answer": call_id }));
    let failed = told("the failure", &|calls| {
        calls[0]["card"]
            .as_str()
            .is_some_and(|words| words != card.message())
    });
    let again = failed[0]["id"].clone();

    press(serde_json::json!({ "answer": again }));
    let answered = told("the answered call", &|calls| {
        calls[0]["answered_at_ms"].is_number()
    });
    assert_eq!(answered[0]["card"], serde_json::Value::Null);
    let open = open_calls(&harness).remove(0);
    assert_eq!(open.handler, CallHandler::Person);
    assert_eq!(open.audio_owner, Some(CallAudioOwner::Phone));
    assert!(
        bridge.is_bridged(answered[0]["modem_call"].as_str().unwrap()),
        "the call has its sound"
    );
    // The modem fails: the call goes on, and the same word brings the button back.
    modem.set_hangup_error_count("0", answered[0]["modem_call"].as_str().unwrap(), 10);
    press(serde_json::json!({ "hang_up": again }));
    assert_eq!(told("the button back", &|_| true), answered);
    modem.set_hangup_error_count("0", answered[0]["modem_call"].as_str().unwrap(), 0);
    press(serde_json::json!({ "hang_up": again }));
    told("no call", &|calls| calls.as_array().unwrap().is_empty());
    assert_eq!(ended_calls(&harness, CallEndReason::HungUp).len(), 1);

    ring(&harness, "+491705550102");
    let second = told("the second call", &|calls| calls[0]["card"].is_string());
    press(serde_json::json!({ "decline": second[0]["id"] }));
    told("no call after the decline", &|calls| {
        calls.as_array().unwrap().is_empty()
    });
    assert_eq!(ended_calls(&harness, CallEndReason::Declined).len(), 1);
}

#[test]
fn cell_1_a_ringing_call_reaches_every_client_and_is_answered_or_declined_from_any_with_the_history_right(
) {
    let mut config = crate::DaemonConfig::for_tests();
    config.machine_name_for_tests = Some("mobian".into());
    let harness = LocalRouterTestHarness::with_config(config);
    let (modem, bridge) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let CallResult::Status { status } = call(&harness, "phone", CallCommand::Status) else {
        panic!("status");
    };
    assert!(
        matches!(status.modem, CallModemState::Watching { ref modem_id, .. } if modem_id == "0")
    );
    assert!(status.open_calls.is_empty());

    // B calls: the card is on the phone's and the laptop's Inbox.
    let first = modem.simulate_incoming_call("0", "+491701234567").unwrap();
    signal(&harness, ModemSignal::Calls);
    wait_until(&harness, "the ringing card", || {
        !ringing_cards(&harness, "phone").is_empty()
    });
    let (scope, card) = ringing_cards(&harness, "laptop").remove(0);
    assert_eq!(ringing_cards(&harness, "phone").len(), 1);
    assert_eq!(card.title(), Some("+491701234567"));
    assert_eq!(card.message(), "Incoming call");
    let wire = serde_json::json!(card);
    assert_eq!(
        wire["call"],
        serde_json::json!({
            "number": "+491701234567",
            "contact_name": null,
            "machine_id": "machine-test",
            "machine_name": "mobian",
            "agent_unavailable": {
                "reason": "Choose a call agent in Phone settings.",
                "remedy": "call_agent"
            }
        })
    );
    assert_eq!(wire.to_string().matches("mobian").count(), 1);
    assert_eq!(
        serde_json::json!(ringing_cards(&harness, "phone")[0].1)["call"],
        wire["call"]
    );
    let kernel_id = harness.with_app(|app| app.config().daemon_id.clone());
    assert_eq!(
        card.kernel_operation_id(),
        Some(format!("call:{kernel_id}:0:{}", first.id).as_str()),
        "the card names the kernel and the modem call it rings for"
    );
    let choices: Vec<&str> = card.choices().iter().map(|choice| choice.id()).collect();
    assert_eq!(choices, ["answer", "decline"]);
    let ringing = open_calls(&harness).remove(0);
    assert_eq!(ringing.state, CallState::RingingIn);

    // The person answers on the phone's card: the card closes on every client, the phone carries the call.
    harness
        .dispatch_with_caller(
            LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                session_id: scope,
                interaction_id: card.id().into(),
                choice_id: "answer".into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            }),
            client("phone"),
        )
        .expect("answer on the card");
    wait_until(&harness, "the answered call", || {
        open_calls(&harness)
            .first()
            .is_some_and(|call| call.state == CallState::Active)
    });
    assert!(ringing_cards(&harness, "laptop").is_empty());
    assert!(ringing_cards(&harness, "phone").is_empty());
    wait_until(&harness, "the call's audio path", || {
        bridge.is_bridged(&first.id)
    });
    let error = try_call(
        &harness,
        "laptop",
        CallCommand::Answer {
            call_id: ringing.call_id.clone(),
            handler: CallHandlerChoice::Person,
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("no longer ringing"), "{error}");

    // B hangs up.
    modem.remote_hangup("0", &first.id).unwrap();
    signal(&harness, ModemSignal::Calls);
    assert!(open_calls(&harness).is_empty());
    assert!(!bridge.is_bridged(&first.id));

    // A second call: Decline on the laptop ends it, and its card closes everywhere.
    let second = modem.simulate_incoming_call("0", "+491707654321").unwrap();
    signal(&harness, ModemSignal::Calls);
    wait_until(&harness, "the second ringing card", || {
        !ringing_cards(&harness, "laptop").is_empty()
    });
    let second_call = open_calls(&harness).remove(0);
    let CallResult::Call { call: declined, .. } = call(
        &harness,
        "laptop",
        CallCommand::Decline {
            call_id: second_call.call_id.clone(),
        },
    ) else {
        panic!("declined call");
    };
    assert_eq!(
        declined.state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    assert_eq!(
        modem.get_call("0", &second.id).unwrap().state,
        crate::calls::ModemCallState::Terminated
    );
    wait_until(&harness, "the second card to close", || {
        ringing_cards(&harness, "phone").is_empty()
    });

    // History, newest first.
    let CallResult::History { calls } = call(
        &harness,
        "phone",
        CallCommand::History {
            before_ms: None,
            limit: 10,
        },
    ) else {
        panic!("history");
    };
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].call_id, second_call.call_id);
    assert_eq!(calls[0].number.as_deref(), Some("+491707654321"));
    assert_eq!(calls[0].handler, CallHandler::None);
    assert_eq!(
        calls[0].audit.ended_by,
        Some(CallActor::Person {
            client: "laptop".into()
        })
    );
    assert_eq!(calls[1].call_id, ringing.call_id);
    assert_eq!(
        calls[1].state,
        CallState::Ended {
            reason: CallEndReason::RemoteEnded
        }
    );
    assert_eq!(calls[1].handler, CallHandler::Person);
    assert_eq!(
        calls[1].audit.handler_chosen_by,
        Some(CallActor::Person {
            client: "ringing card".into()
        })
    );
    assert!(calls[1].answered_at_ms.is_some() && calls[1].ended_at_ms.is_some());
    let CallResult::Call { call: read, .. } = call(
        &harness,
        "laptop",
        CallCommand::Read {
            call_id: ringing.call_id.clone(),
            after_seq: 0,
        },
    ) else {
        panic!("read");
    };
    assert_eq!(*read, calls[1], "an ended call reads from the history");
}

#[test]
fn cell_16_an_agent_call_to_an_emergency_number_is_refused_with_the_call_offer_and_no_call_appears()
{
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);

    for number in ["112", "911", "999", "110", "000"] {
        let result = call(
            &harness,
            "phone",
            CallCommand::Place {
                number: number.into(),
                handler: CallHandlerChoice::Agent {
                    instruction: "call for help".into(),
                },
            },
        );
        assert_eq!(
            result,
            CallResult::EmergencyNumber {
                number: number.into()
            }
        );
    }

    assert!(open_calls(&harness).is_empty());
    assert!(harness
        .block_on_test_task(crate::calls::ModemBackend::list_calls(modem.as_ref(), "0"))
        .unwrap()
        .is_empty());
    let CallResult::History { calls } = call(
        &harness,
        "phone",
        CallCommand::History {
            before_ms: None,
            limit: 10,
        },
    ) else {
        panic!("history");
    };
    assert!(calls.is_empty(), "no call object appears");
}

#[test]
fn cell_18_every_call_has_its_audit_fields_and_no_audio_reaches_the_disk() {
    let harness = LocalRouterTestHarness::new();
    let (modem, bridge) = harness.runtime_state().calls().test_parts();
    bridge.delay_starts(Duration::from_millis(25));
    signal(&harness, ModemSignal::Modems);
    let incoming = modem.simulate_incoming_call("0", "+491701234567").unwrap();
    signal(&harness, ModemSignal::Calls);
    let ringing = open_calls(&harness).remove(0);
    call(
        &harness,
        "phone",
        CallCommand::Answer {
            call_id: ringing.call_id.clone(),
            handler: CallHandlerChoice::Person,
        },
    );
    // A person's answer returns while the audio bridge is still starting.
    harness.block_on_test_task(harness.runtime_state().calls().audio_settled());
    // Audio moves through the call's bridge in memory only.
    bridge.push_rx_audio(&incoming.id, &[7; 3200]).unwrap();
    bridge.push_tx_audio(&incoming.id, &[9; 3200]).unwrap();
    call(
        &harness,
        "phone",
        CallCommand::SetAudioRoute {
            call_id: ringing.call_id.clone(),
            muted: true,
            speaker: true,
        },
    );
    call(
        &harness,
        "phone",
        CallCommand::Hangup {
            call_id: ringing.call_id.clone(),
        },
    );

    let CallResult::History { calls } = call(
        &harness,
        "laptop",
        CallCommand::History {
            before_ms: None,
            limit: 1,
        },
    ) else {
        panic!("history");
    };
    let row = serde_json::to_value(&calls[0]).unwrap();
    for field in [
        "number",
        "contact_name",
        "direction",
        "started_at_ms",
        "answered_at_ms",
        "ended_at_ms",
        "handler",
        "state",
    ] {
        assert!(row.get(field).is_some(), "{field} in {row}");
    }
    let audit = &row["audit"];
    assert_eq!(
        audit["handler_chosen_by"],
        serde_json::json!({"by": "person", "client": "phone"})
    );
    assert_eq!(
        audit["ended_by"],
        serde_json::json!({"by": "person", "client": "phone"})
    );
    assert_eq!(audit["voice_mode"], "none");
    assert_eq!(audit["voice_services"], serde_json::json!([]));
    assert_eq!(audit["disclosure_played"], false);
    assert_eq!(audit["tools_used"], serde_json::json!([]));
    assert_eq!(audit["audio_kept"], false);
    assert_eq!(calls[0].audit.voice_mode, CallVoiceMode::None);
    assert_eq!(
        calls[0].audio,
        crate::local::CallAudioRoute {
            muted: true,
            speaker: true
        }
    );
    assert_eq!(
        calls[0].state,
        CallState::Ended {
            reason: CallEndReason::HungUp
        }
    );

    assert!(
        bridge.take_rx_audio(&incoming.id).is_empty(),
        "call audio dropped at the end"
    );
    assert!(bridge.take_tx_audio(&incoming.id).is_empty());
    let root = harness.with_app(|app| app.config().private_runtime_state_root());
    let state_root = root.parent().unwrap_or(&root).to_path_buf();
    assert_eq!(audio_files(&state_root), Vec::<std::path::PathBuf>::new());
}

#[test]
fn only_the_kernel_owner_uses_the_phone() {
    let harness = LocalRouterTestHarness::new();
    signal(&harness, ModemSignal::Modems);
    let error = harness
        .dispatch_as_user(
            "mallory",
            LocalDaemonRequest::Call(CallRequest {
                command: CallCommand::Status,
            }),
        )
        .unwrap_err();
    assert!(error.to_string().contains("owner"), "{error}");
}

#[test]
fn a_call_signal_looks_for_the_modem_when_none_was_watched_yet() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    // No modem signal first: the SIM became ready after the kernel started.
    modem.simulate_incoming_call("0", "+491701234567").unwrap();

    signal(&harness, ModemSignal::Calls);

    let ringing = open_calls(&harness);
    assert_eq!(ringing.len(), 1);
    assert_eq!(ringing[0].state, CallState::RingingIn);
    wait_until(&harness, "the ringing card", || {
        !ringing_cards(&harness, "phone").is_empty()
    });
}

#[test]
fn phone_mute_request_reaches_the_bridge_and_logs_applied_and_refused_routes() {
    crate::test_support::isolated_env_test!();
    let path = crate::logging::init_process_logger("calls-route-test").unwrap();
    let harness = LocalRouterTestHarness::new();
    let (modem, bridge) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    bridge.delay_starts(Duration::from_millis(300));
    let incoming = modem.simulate_incoming_call("0", "+491705550101").unwrap();
    signal(&harness, ModemSignal::Calls);
    let id = open_calls(&harness).remove(0).call_id;
    // PhoneWindow's Mute request, including the unchanged speaker setting.
    let mute = || {
        harness.dispatch_with_caller(
            serde_json::from_value(serde_json::json!({"Call":{"command":{
                "op":"set_audio_route","call_id":id,"muted":true,"speaker":false
            }}}))
            .unwrap(),
            client("private-client-id"),
        )
    };
    mute().expect_err("still ringing");
    call(
        &harness,
        "phone",
        CallCommand::Answer {
            call_id: id.clone(),
            handler: CallHandlerChoice::Person,
        },
    );
    mute().unwrap();
    assert_eq!(bridge.audio_route(&incoming.id), Some((true, false)));
    assert!(open_calls(&harness)[0].audio.muted);
    call(
        &harness,
        "phone",
        CallCommand::Hangup {
            call_id: id.clone(),
        },
    );
    let CallResult::History { calls } = call(
        &harness,
        "phone",
        CallCommand::History {
            before_ms: None,
            limit: 1,
        },
    ) else {
        panic!("call history");
    };
    assert!(calls[0].audio.muted && !calls[0].audio.speaker);
    drop(crate::logging::ProcessLogGuard);
    let rows: Vec<_> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|row| {
            row["component"] == "calls.audio" && row["level"] == "info" && row["call_id"] == id
        })
        .collect();
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert_eq!(rows[0]["message"], "audio route requested");
    assert_eq!(rows[1]["message"], "audio route refused");
    assert_eq!(rows[1]["reason"], "call_not_active");
    assert_eq!(rows[2]["message"], "audio route requested");
    assert_eq!(rows[3]["message"], "audio route applied");
    for row in rows {
        assert_eq!(row["muted"], true);
        assert_eq!(row["speaker"], false);
        assert!(!row.to_string().contains("491705550101"));
        assert!(!row.to_string().contains("private-client-id"));
    }
}

#[test]
fn the_persons_answer_shows_at_once_while_the_call_audio_starts_and_a_hang_up_meanwhile_stops_it() {
    let harness = LocalRouterTestHarness::new();
    let (modem, bridge) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    // callaudiod's mode switch: the call audio takes seconds to start.
    bridge.delay_starts(Duration::from_secs(3));
    let incoming = modem.simulate_incoming_call("0", "+491701234567").unwrap();
    signal(&harness, ModemSignal::Calls);
    let ringing = open_calls(&harness).remove(0);

    let asked = Instant::now();
    let CallResult::Call { call: answered, .. } = call(
        &harness,
        "phone",
        CallCommand::Answer {
            call_id: ringing.call_id.clone(),
            handler: CallHandlerChoice::Person,
        },
    ) else {
        panic!("the answered call")
    };
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "the answer waited {:?} for the call audio",
        asked.elapsed()
    );
    assert_eq!(answered.state, CallState::Active);
    assert_eq!(answered.handler, CallHandler::Person);
    assert_eq!(
        open_calls(&harness)[0].state,
        CallState::Active,
        "the calls feed shows the call answered"
    );
    assert!(
        !bridge.is_bridged(&incoming.id),
        "its audio is still starting"
    );

    // The person's next action is not refused while the audio starts: the hang-up ends the call at once.
    let CallResult::Call { call: ended, .. } = call(
        &harness,
        "laptop",
        CallCommand::Hangup {
            call_id: ringing.call_id.clone(),
        },
    ) else {
        panic!("the ended call")
    };
    assert_eq!(
        ended.state,
        CallState::Ended {
            reason: CallEndReason::HungUp
        }
    );
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "{:?}",
        asked.elapsed()
    );
    assert!(open_calls(&harness).is_empty());

    // The audio that finished starting after the hang-up is stopped right after.
    wait_until(&harness, "the started audio", || {
        bridge.started_history().contains(&incoming.id)
    });
    wait_until(&harness, "the audio stopped", || {
        !bridge.is_bridged(&incoming.id) && bridge.stopped_history().contains(&incoming.id)
    });
}

#[test]
fn phone_dtmf_request_sends_only_valid_tones_on_an_active_call() {
    crate::test_support::isolated_env_test!();
    let path = crate::logging::init_process_logger("calls-dtmf-test").unwrap();
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let incoming = modem.simulate_incoming_call("0", "+12025550123").unwrap();
    signal(&harness, ModemSignal::Calls);
    let id = open_calls(&harness).remove(0).call_id;
    let send = |tones: &str| {
        harness.dispatch_with_caller(
            serde_json::from_value(serde_json::json!({"Call":{"command":{
                "op":"send_dtmf","call_id":id,"tones":tones
            }}}))
            .unwrap(),
            client("private-client-id"),
        )
    };
    let refused = |tones: &str, code: &str| {
        let error = crate::transport::kernel_protocol::map_kernel_error(&send(tones).unwrap_err());
        assert_eq!(error.code, code);
        assert!(!error.retryable);
        assert!(!error.message.contains("transport"));
        assert!(!error.message.contains("DTMF"));
    };
    refused("123#", "call_not_active");
    call(
        &harness,
        "phone",
        CallCommand::Answer {
            call_id: id.clone(),
            handler: CallHandlerChoice::Person,
        },
    );
    for invalid in ["", "12X", &"1".repeat(65)] {
        refused(invalid, "call_invalid_dtmf");
    }
    let LocalDaemonResponse::Call {
        result: CallResult::Call { call: active, .. },
    } = send("123#").unwrap()
    else {
        panic!("expected the call detail");
    };
    assert_eq!(active.call_id, id);
    assert_eq!(active.state, CallState::Active);
    call(
        &harness,
        "phone",
        CallCommand::Hangup {
            call_id: id.clone(),
        },
    );
    refused("123#", "call_not_found");
    assert_eq!(modem.dtmf_history(&incoming.id), ["123#"]);

    drop(crate::logging::ProcessLogGuard);
    let rows: Vec<_> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|row| row["component"] == "calls.dtmf" && row["level"] == "info")
        .collect();
    assert!(rows.iter().any(|row| row["call_id"] == id));
    for row in rows {
        for private in ["123#", "12X", "12025550123", "private-client-id"] {
            assert!(!row.to_string().contains(private));
        }
    }
}

#[test]
fn row_1289_ringing_card_decline_failure_reraises_card_with_guidance_instead_of_going_silent() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let incoming = modem.simulate_incoming_call("0", "+491705550189").unwrap();
    signal(&harness, ModemSignal::Calls);
    wait_until(&harness, "initial ringing card", || {
        !ringing_cards(&harness, "phone").is_empty()
    });
    let call_id = open_calls(&harness).remove(0).call_id;

    // Modem accepts --hangup with Ok(()) but keeps the call ringing-in across retries.
    modem.set_hangup_noop_count("0", &incoming.id, 10);
    let (scope, card) = ringing_cards(&harness, "phone").remove(0);
    harness
        .dispatch_with_caller(
            LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                session_id: scope,
                interaction_id: card.id().into(),
                choice_id: "decline".into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            }),
            client("phone"),
        )
        .unwrap();

    // The card must come back with actionable guidance instead of leaving the phone silent.
    wait_until(
        &harness,
        "re-raised ringing card with decline guidance",
        || {
            ringing_cards(&harness, "phone")
                .iter()
                .any(|(_, c)| c.message().contains("Could not decline"))
        },
    );
    assert_eq!(open_calls(&harness).len(), 1);
    assert_eq!(open_calls(&harness)[0].state, CallState::RingingIn);
    assert_eq!(
        modem.get_call("0", &incoming.id).unwrap().state,
        crate::calls::ModemCallState::RingingIn
    );

    // Once the modem actually terminates, tapping Decline again ends the call once as Declined.
    modem.set_hangup_noop_count("0", &incoming.id, 0);
    let (scope2, card2) = ringing_cards(&harness, "phone").remove(0);
    harness
        .dispatch_with_caller(
            LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                session_id: scope2,
                interaction_id: card2.id().into(),
                choice_id: "decline".into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            }),
            client("phone"),
        )
        .unwrap();

    wait_until(
        &harness,
        "call ended, card closed, and history published",
        || {
            if !open_calls(&harness).is_empty() || !ringing_cards(&harness, "phone").is_empty() {
                return false;
            }
            matches!(
                call(
                    &harness,
                    "phone",
                    CallCommand::History {
                        before_ms: None,
                        limit: 10,
                    },
                ),
                CallResult::History { calls }
                    if calls.len() == 1
                        && calls[0].call_id == call_id
                        && matches!(calls[0].state, CallState::Ended { .. })
            )
        },
    );
    assert_eq!(
        modem.get_call("0", &incoming.id).unwrap().state,
        crate::calls::ModemCallState::Terminated
    );
    let CallResult::History { calls } = call(
        &harness,
        "phone",
        CallCommand::History {
            before_ms: None,
            limit: 10,
        },
    ) else {
        panic!("expected history");
    };
    assert_eq!(calls.len(), 1, "exactly one Declined entry: {calls:?}");
    assert_eq!(calls[0].call_id, call_id);
    assert_eq!(
        calls[0].state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
}

#[test]
fn unknown_call_action_returns_a_plain_refusal_over_the_relay() {
    let harness = LocalRouterTestHarness::new();
    let request = serde_json::from_value(serde_json::json!({"Call":{"command":{
        "op":"future_action","call_id":"sim-call","future_field":true
    }}}))
    .unwrap();
    let error = harness
        .dispatch_with_caller(request, client("phone"))
        .unwrap_err();
    let refusal = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(refusal.code, "call_unsupported_operation");
    assert_eq!(
        refusal.message,
        "This phone does not support that call action."
    );
    assert!(!refusal.retryable);
}

/// Row 1489: ModemManager keeps every ended call until it is deleted, and reading them all made each incoming call
/// ring later. Once the kernel has stored a call as ended, its ModemManager call is deleted. A call still open, or
/// one the kernel never tracked, stays.
#[test]
fn an_ended_call_is_deleted_from_modem_manager_once_stored_and_an_open_or_unknown_one_stays() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    // A call that rang and ended before the kernel saw it: never tracked, never deleted.
    let unknown = modem.simulate_incoming_call("0", "+491700000001").unwrap();
    modem.remote_hangup("0", &unknown.id).unwrap();
    signal(&harness, ModemSignal::Calls);

    let missed = modem.simulate_incoming_call("0", "+491700000002").unwrap();
    signal(&harness, ModemSignal::Calls);
    let ringing = open_calls(&harness);
    assert_eq!(ringing.len(), 1, "{ringing:?}");
    let answered = modem.simulate_incoming_call("0", "+491700000003").unwrap();
    signal(&harness, ModemSignal::Calls);
    let answered_call = open_calls(&harness)
        .into_iter()
        .find(|open| open.number.as_deref() == Some("+491700000003"))
        .expect("second ringing call");
    call(
        &harness,
        "phone",
        CallCommand::Answer {
            call_id: answered_call.call_id.clone(),
            handler: CallHandlerChoice::Person,
        },
    );

    // The first caller gives up: the missed call is stored and its ModemManager call deleted.
    modem.remote_hangup("0", &missed.id).unwrap();
    signal(&harness, ModemSignal::Calls);
    assert!(
        modem.get_call("0", &missed.id).is_none(),
        "the stored missed call is deleted from ModemManager"
    );
    assert_eq!(
        modem.get_call("0", &unknown.id).map(|call| call.state),
        Some(crate::calls::ModemCallState::Terminated),
        "a call the kernel never tracked stays"
    );
    assert_eq!(
        modem.get_call("0", &answered.id).map(|call| call.state),
        Some(crate::calls::ModemCallState::Active),
        "the open call stays"
    );

    // The person hangs up: once ModemManager reports the call ended, it is deleted too.
    call(
        &harness,
        "phone",
        CallCommand::Hangup {
            call_id: answered_call.call_id.clone(),
        },
    );
    assert!(modem.get_call("0", &answered.id).is_some());
    signal(&harness, ModemSignal::Calls);
    assert!(modem.get_call("0", &answered.id).is_none());
    assert!(modem.get_call("0", &unknown.id).is_some());

    let CallResult::History { calls } = call(
        &harness,
        "phone",
        CallCommand::History {
            before_ms: None,
            limit: 10,
        },
    ) else {
        panic!("history");
    };
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].number.as_deref(), Some("+491700000003"));
    assert_eq!(calls[1].number.as_deref(), Some("+491700000002"));
    assert_eq!(
        calls[1].state,
        CallState::Ended {
            reason: CallEndReason::Missed
        }
    );
}

/// Row 1802: the person deletes an ended call. Its entry and its Inbox card go, on every client; a call that is
/// not over stays.
#[test]
fn row_1802_the_person_deletes_an_ended_call_and_not_one_that_still_rings() {
    let harness = LocalRouterTestHarness::new();
    let (modem, _) = harness.runtime_state().calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let incoming = modem.simulate_incoming_call("0", "+491705550189").unwrap();
    signal(&harness, ModemSignal::Calls);
    wait_until(&harness, "the ringing card", || {
        !ringing_cards(&harness, "phone").is_empty()
    });
    let call_id = open_calls(&harness).remove(0).call_id;
    let delete = |client: &str, call_id: &str| {
        try_call(
            &harness,
            client,
            CallCommand::Delete {
                call_id: call_id.into(),
            },
        )
    };
    let refused = delete("phone", &call_id).unwrap_err().to_string();
    assert!(refused.contains("not over yet"), "{refused}");
    assert_eq!(open_calls(&harness).len(), 1);

    modem.remote_hangup("0", &incoming.id).unwrap();
    signal(&harness, ModemSignal::Calls);
    let state = harness.runtime_state();
    let owner = state.kernel_owner_user_id();
    let cards = || {
        state
            .durable_state_store()
            .person_inbox_all_notices(&owner, crate::session::unix_epoch_ms())
            .unwrap()
            .iter()
            .filter(|notice| notice.is_phone_missed_call())
            .count()
    };
    wait_until(&harness, "the missed call's card", || cards() == 1);
    let status = || match call(&harness, "laptop", CallCommand::Status) {
        CallResult::Status { status } => (status.missed_count, status.deleted_calls),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(status(), (1, 0));

    // From another machine, and once more: the answer is the same.
    for client in ["laptop", "phone"] {
        assert_eq!(
            delete(client, &call_id).unwrap(),
            CallResult::Deleted {
                call_id: call_id.clone()
            }
        );
    }
    assert_eq!(status(), (0, 1));
    assert_eq!(cards(), 0);
    let CallResult::History { calls } = call(
        &harness,
        "phone",
        CallCommand::History {
            before_ms: None,
            limit: 10,
        },
    ) else {
        panic!("expected history");
    };
    assert!(calls.is_empty(), "{calls:?}");
    let unknown = delete("phone", "call-unknown").unwrap_err().to_string();
    assert!(unknown.contains("There is no such call."), "{unknown}");
}

#[test]
fn row_2094_caller_hangup_during_slow_card_answer_closes_call_without_another_modem_signal() {
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let (modem, bridge) = state.calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (modem_call, scope, card) = ring(&harness, ANNA);
    let call_id = open_calls(&harness).remove(0).call_id;
    modem.delay_accepts(Duration::from_millis(250));

    tap(&harness, &scope, &card, "answer");
    wait_until(&harness, "modem accepted the answer", || {
        modem.accept_history().len() == 1
    });
    // Caller hangs up while the answer is still finishing (`tracked.acting == true`). The
    // modem signal during the action skips the call, and no second signal follows.
    modem.remote_hangup("0", &modem_call).unwrap();
    signal(&harness, ModemSignal::Calls);
    assert!(
        !state.calls().has_held_back(),
        "no second ringing call was held back"
    );
    assert!(
        state.calls().needs_reconcile(),
        "skipped acting call must flag reconcile needed"
    );

    wait_until(&harness, "call closed after slow card answer", || {
        open_calls(&harness).is_empty()
    });
    settle(&harness);
    assert!(
        ended_calls(&harness, CallEndReason::RemoteEnded)
            .iter()
            .any(|call| call.call_id == call_id),
        "history must record RemoteEnded"
    );
    assert_eq!(
        bridge.audio_use(&modem_call),
        None,
        "audio bridge must be released when the call closes"
    );
}

#[test]
fn row_2094_caller_hangup_during_slow_client_answer_closes_call_without_another_modem_signal() {
    let harness = LocalRouterTestHarness::new();
    let state = harness.runtime_state();
    let (modem, bridge) = state.calls().test_parts();
    signal(&harness, ModemSignal::Modems);
    let (modem_call, _, _) = ring(&harness, ANNA);
    let call_id = open_calls(&harness).remove(0).call_id;
    modem.delay_accepts(Duration::from_millis(250));

    let hangup_state = harness.runtime_state();
    let hangup_modem_call = modem_call.clone();
    let hangup_task = harness.spawn_test_task(async move {
        while modem.accept_history().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        modem.remote_hangup("0", &hangup_modem_call).unwrap();
        hangup_state.reconcile_calls(ModemSignal::Calls).await;
        assert!(!hangup_state.calls().has_held_back());
        assert!(hangup_state.calls().needs_reconcile());
    });

    call(
        &harness,
        "phone",
        CallCommand::Answer {
            call_id: call_id.clone(),
            handler: CallHandlerChoice::Person,
        },
    );
    harness.block_on_test_task(hangup_task).unwrap();

    wait_until(&harness, "call closed after slow client answer", || {
        open_calls(&harness).is_empty()
    });
    settle(&harness);
    assert!(
        ended_calls(&harness, CallEndReason::RemoteEnded)
            .iter()
            .any(|call| call.call_id == call_id),
        "history must keep RemoteEnded without being overwritten by Active"
    );
    assert_eq!(
        bridge.audio_use(&modem_call),
        None,
        "audio bridge must be released when the call closes"
    );
}
