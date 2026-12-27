//! Row 1794: the modem refuses an answer that comes too early, ends its entry of the call and lists the call again.
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::modem::AcceptRefusal;
use super::*;
use crate::local::{CallActor, CallEndReason, CallSnapshot, CallState};
use crate::test_temp_dir::TestTempDir;

const CALLER: &str = "+15550101";
const OTHER: &str = "+15550202";

struct Phone {
    _dir: TestTempDir,
    service: Arc<CallService>,
    modem: Arc<MockModemBackend>,
}

fn listed_again_as(numbers: &[&str]) -> AcceptRefusal {
    AcceptRefusal {
        ends_entry: true,
        lists: numbers.iter().map(|number| number.to_string()).collect(),
    }
}

impl Phone {
    async fn new(name: &str) -> Self {
        let dir = TestTempDir::new(name);
        let service = CallService::with_test_modem(dir.path().to_path_buf());
        let (modem, _) = service.test_parts();
        service.watch_modem().await;
        Self {
            _dir: dir,
            service,
            modem,
        }
    }

    async fn ring(&self, number: &str) -> (CallSnapshot, String) {
        let incoming = self.modem.simulate_incoming_call("0", number).unwrap();
        let changed = self.read().await;
        assert_eq!(changed.len(), 1, "{changed:?}");
        (changed[0].clone(), incoming.id)
    }

    async fn read(&self) -> Vec<CallSnapshot> {
        self.service.reconcile(12 * 60).await.unwrap()
    }

    async fn answer(&self, call: &CallSnapshot) -> Result<CallSnapshot, DaemonError> {
        self.service.answer(&call.call_id, person("phone")).await
    }

    fn state_of(&self, modem_call: &str) -> ModemCallState {
        self.modem.get_call("0", modem_call).unwrap().state
    }
}

fn person(client: &str) -> CallActor {
    CallActor::Person {
        client: client.into(),
    }
}

fn next(modem_call: &str) -> String {
    (modem_call.parse::<u64>().unwrap() + 1).to_string()
}

#[tokio::test]
async fn an_answer_the_modem_refuses_answers_the_same_call_when_it_is_listed_again() {
    let phone = Phone::new("answer-again").await;
    let (ringing, first) = phone.ring(CALLER).await;
    phone.modem.refuse_accepts([listed_again_as(&[CALLER])]);

    let began = Instant::now();
    let answered = phone.answer(&ringing).await.unwrap();

    assert_eq!(
        answered.call_id, ringing.call_id,
        "the same call for the person"
    );
    assert_eq!(answered.state, CallState::Active);
    assert_eq!(phone.modem.accept_history(), [first.clone(), next(&first)]);
    assert!(
        began.elapsed() >= Duration::from_millis(500),
        "not at once again"
    );
    assert!(began.elapsed() < Duration::from_secs(3));
    assert!(phone.read().await.is_empty(), "no second call, none ended");
    assert_eq!(phone.service.open_calls().len(), 1);
    phone.service.delete_ended_modem_calls().await;
    assert!(
        phone.modem.get_call("0", &first).is_none(),
        "the entry the modem ended is cleared away"
    );
    let ended = phone
        .service
        .hangup(&ringing.call_id, person("phone"))
        .await
        .unwrap();
    assert!(matches!(ended.state, CallState::Ended { .. }));
    assert_eq!(phone.state_of(&next(&first)), ModemCallState::Terminated);
}

#[tokio::test]
async fn the_call_listed_again_gets_no_card_of_its_own_while_the_answer_runs() {
    let phone = Phone::new("answer-again-no-card").await;
    let (ringing, first) = phone.ring(CALLER).await;
    phone.modem.refuse_accepts([listed_again_as(&[])]);

    let (answered, during) = tokio::join!(phone.answer(&ringing), async {
        tokio::time::sleep(Duration::from_millis(250)).await;
        // ModemManager can list the call before it knows the number.
        let listed = phone.modem.simulate_incoming_call("0", "").unwrap();
        let without_number = phone.read().await;
        phone.modem.set_call_number("0", &listed.id, CALLER);
        let with_number = phone.read().await;
        (without_number, with_number)
    });

    assert_eq!(during, (vec![], vec![]));
    assert_eq!(answered.unwrap().call_id, ringing.call_id);
    assert_eq!(phone.modem.accept_history(), [first.clone(), next(&first)]);
}

#[tokio::test]
async fn the_same_caller_giving_up_during_a_refused_answer_is_not_listed_twice() {
    let phone = Phone::new("answer-again-gave-up").await;
    let (ringing, _) = phone.ring(CALLER).await;
    // Two entries of one number: neither is taken, both are held back, and both end.
    phone
        .modem
        .refuse_accepts([listed_again_as(&[CALLER, CALLER])]);

    let (answered, ()) = tokio::join!(phone.answer(&ringing), async {
        while phone.modem.accept_history().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(phone.read().await.is_empty());
        assert!(phone.service.has_held_back());
        for held in phone.modem.list_call_ids("0").await.unwrap() {
            if phone.state_of(&held) == ModemCallState::RingingIn {
                phone.modem.remote_hangup("0", &held).unwrap();
            }
        }
    });

    answered.unwrap_err();
    let ended = phone.read().await;
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0].call_id, ringing.call_id);
    assert!(!phone.service.has_held_back());
    assert!(phone.service.open_calls().is_empty());
}

/// A second caller is held back while their number is not known yet, is let in once it is known, and is gone before
/// the first call is answered.
#[tokio::test]
async fn a_held_back_caller_let_in_during_the_same_answer_is_listed_once() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Second {
        Rings,
        AnsweredInThePhoneShell,
        DeclinedByPolicy,
    }
    for (case, reason) in [
        (Second::Rings, CallEndReason::Missed),
        (Second::AnsweredInThePhoneShell, CallEndReason::RemoteEnded),
        (Second::DeclinedByPolicy, CallEndReason::DeclinedByPolicy),
    ] {
        let phone = Phone::new("answer-again-let-in").await;
        if case == Second::DeclinedByPolicy {
            phone
                .service
                .update_policy(CallPolicy {
                    inbound_mode: InboundCallMode::AutoAnswerAllowed,
                    allowed_numbers: vec![CALLER.into()],
                    ..Default::default()
                })
                .unwrap();
        }
        let (ringing, _) = phone.ring(CALLER).await;
        // The answer looks for its call until the end of the second one.
        phone.modem.refuse_accepts([listed_again_as(&[])]);

        let (answered, mut seen) = tokio::join!(phone.answer(&ringing), async {
            while phone.modem.accept_history().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let second = phone.modem.simulate_incoming_call("0", "").unwrap();
            assert!(phone.read().await.is_empty(), "{case:?}");
            assert!(phone.service.has_held_back(), "{case:?}");
            phone.modem.set_call_number("0", &second.id, OTHER);
            if case == Second::AnsweredInThePhoneShell {
                phone.modem.accept_call("0", &second.id).await.unwrap();
            }
            let mut seen = phone.read().await;
            assert_eq!(seen.len(), 1, "{case:?}: let in during the answer");
            if case != Second::DeclinedByPolicy {
                phone.modem.remote_hangup("0", &second.id).unwrap();
            }
            seen.extend(phone.read().await);
            assert!(!phone.service.has_held_back(), "{case:?}");
            phone.modem.simulate_incoming_call("0", CALLER).unwrap();
            seen
        });

        assert_eq!(answered.unwrap().state, CallState::Active, "{case:?}");
        seen.extend(phone.read().await);
        let ended: Vec<_> = seen
            .iter()
            .filter(|call| matches!(call.state, CallState::Ended { .. }))
            .collect();
        assert_eq!(ended.len(), 1, "{case:?}: {ended:?}");
        assert_eq!(ended[0].state, CallState::Ended { reason }, "{case:?}");
        assert!(
            seen.iter().all(|call| call.call_id == ended[0].call_id),
            "{case:?}: one entry for the second caller: {seen:?}"
        );
        let open = phone.service.open_calls();
        assert_eq!(open.len(), 1, "{case:?}");
        assert_eq!(open[0].call_id, ringing.call_id, "{case:?}");
    }
}

#[tokio::test]
async fn a_refused_answer_never_takes_another_callers_call() {
    let phone = Phone::new("answer-again-other").await;
    let (ringing, first) = phone.ring(CALLER).await;
    phone.modem.refuse_accepts([listed_again_as(&[OTHER])]);

    let began = Instant::now();
    phone.answer(&ringing).await.unwrap_err();

    assert!(
        began.elapsed() < Duration::from_secs(3),
        "at most about 2 s"
    );
    assert_eq!(phone.modem.accept_history(), std::slice::from_ref(&first));
    assert_eq!(phone.state_of(&next(&first)), ModemCallState::RingingIn);
    let changed = phone.read().await;
    assert!(changed
        .iter()
        .any(|call| call.number.as_deref() == Some(OTHER) && call.state == CallState::RingingIn));
}

#[tokio::test]
async fn callers_without_a_number_and_two_calls_of_one_number_are_never_guessed() {
    for (name, number, lists) in [
        ("withheld", "", vec![""]),
        ("two", CALLER, vec![CALLER, CALLER]),
    ] {
        let phone = Phone::new(&format!("answer-again-{name}")).await;
        let (ringing, first) = phone.ring(number).await;
        phone.modem.refuse_accepts([listed_again_as(&lists)]);

        phone.answer(&ringing).await.unwrap_err();

        assert_eq!(phone.modem.accept_history(), [first], "{name}");
        let ringing: Vec<_> = phone.read().await;
        assert_eq!(
            ringing
                .iter()
                .filter(|call| call.state == CallState::RingingIn)
                .count(),
            lists.len(),
            "{name}: every call still rings for the person"
        );
    }
}

#[tokio::test]
async fn a_call_the_caller_ended_is_over_even_when_the_same_caller_rings_again() {
    let phone = Phone::new("answer-again-ended").await;
    let (ringing, first) = phone.ring(CALLER).await;
    phone.modem.remote_hangup("0", &first).unwrap();
    let again = phone.modem.simulate_incoming_call("0", CALLER).unwrap();

    let began = Instant::now();
    phone.answer(&ringing).await.unwrap_err();

    assert!(
        began.elapsed() < Duration::from_millis(500),
        "nothing to look for"
    );
    assert_eq!(phone.modem.accept_history(), [first]);
    assert_eq!(phone.state_of(&again.id), ModemCallState::RingingIn);
    let changed = phone.read().await;
    assert_eq!(changed.len(), 2, "one missed, one new: {changed:?}");
}

#[tokio::test]
async fn one_tap_tries_at_most_twice_and_the_call_then_rings_on_under_the_same_card() {
    let phone = Phone::new("answer-again-twice").await;
    let (ringing, first) = phone.ring(CALLER).await;
    phone
        .modem
        .refuse_accepts([listed_again_as(&[CALLER]), listed_again_as(&[CALLER])]);

    phone.answer(&ringing).await.unwrap_err();

    let second = next(&first);
    let third = next(&second);
    assert_eq!(
        phone.modem.accept_history(),
        [first.clone(), second.clone()]
    );
    assert!(phone.read().await.is_empty(), "the same call rings on");
    let open = phone.service.open_calls();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].call_id, ringing.call_id);
    assert_eq!(open[0].state, CallState::RingingIn);

    // The Answer button works.
    let answered = phone.answer(&ringing).await.unwrap();
    assert_eq!(answered.state, CallState::Active);
    assert_eq!(phone.modem.accept_history(), [first, second, third]);
}

#[tokio::test]
async fn a_call_listed_late_after_the_second_refusal_keeps_its_card() {
    let phone = Phone::new("answer-again-twice-late").await;
    let (ringing, first) = phone.ring(CALLER).await;
    phone
        .modem
        .refuse_accepts([listed_again_as(&[CALLER]), listed_again_as(&[])]);

    let (answered, ()) = tokio::join!(phone.answer(&ringing), async {
        while phone.modem.accept_history().len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(phone.read().await.is_empty(), "the kernel still looks");
        tokio::time::sleep(Duration::from_millis(150)).await;
        phone.modem.simulate_incoming_call("0", CALLER).unwrap();
    });

    answered.unwrap_err();
    assert!(phone.read().await.is_empty(), "the same call rings on");
    let open = phone.service.open_calls();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].call_id, ringing.call_id);
    assert_eq!(phone.modem.accept_history(), [first.clone(), next(&first)]);
}

#[tokio::test]
async fn a_refusal_that_leaves_the_call_ringing_is_tried_once_more() {
    let phone = Phone::new("answer-again-same-entry").await;
    let (ringing, first) = phone.ring("").await;
    phone.modem.refuse_accepts([AcceptRefusal {
        ends_entry: false,
        lists: vec![],
    }]);

    assert_eq!(
        phone.answer(&ringing).await.unwrap().state,
        CallState::Active
    );
    assert_eq!(phone.modem.accept_history(), [first.clone(), first]);
}

#[tokio::test]
async fn a_decline_while_the_answer_looks_wins_and_ends_the_call_that_rings() {
    let phone = Phone::new("answer-again-decline").await;
    let (ringing, first) = phone.ring(CALLER).await;
    phone.modem.refuse_accepts([listed_again_as(&[])]);

    let (answered, declined, second_tap) = tokio::join!(
        phone.answer(&ringing),
        async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            phone
                .service
                .decline(&ringing.call_id, person("desk"))
                .await
        },
        async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let second_tap = phone.answer(&ringing).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            phone.modem.simulate_incoming_call("0", CALLER).unwrap();
            second_tap
        }
    );

    answered.unwrap_err();
    second_tap.unwrap_err();
    assert_eq!(
        declined.unwrap().state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    assert_eq!(
        phone.modem.accept_history(),
        std::slice::from_ref(&first),
        "never answered"
    );
    assert_eq!(phone.state_of(&next(&first)), ModemCallState::Terminated);
    assert!(phone.service.open_calls().is_empty());
}

#[tokio::test]
async fn row_2352_hangup_interrupts_answer_at_all_three_moments_and_ends_call_at_modem() {
    // Moment 1: hang-up arrives BEFORE the modem took the answer (while the answer waits after a refusal).
    {
        let phone = Phone::new("hangup-before-modem-accept").await;
        let (ringing, first) = phone.ring(CALLER).await;
        phone.modem.refuse_accepts([listed_again_as(&[])]);

        let (answered, hung_up, _) = tokio::join!(
            phone.answer(&ringing),
            async {
                tokio::time::sleep(Duration::from_millis(120)).await;
                phone
                    .service
                    .hangup(&ringing.call_id, person("phone"))
                    .await
            },
            async {
                tokio::time::sleep(Duration::from_millis(220)).await;
                phone.modem.simulate_incoming_call("0", CALLER).unwrap();
            }
        );

        answered.unwrap_err();
        let ended = hung_up.expect("hangup before modem accept must succeed");
        assert!(matches!(ended.state, CallState::Ended { .. }));
        assert_eq!(phone.state_of(&next(&first)), ModemCallState::Terminated);
        assert!(phone.service.open_calls().is_empty());
    }

    // Moment 2: hang-up arrives WHILE the modem is taking the answer (accept_call in flight).
    {
        let phone = Phone::new("hangup-during-modem-accept").await;
        let (ringing, modem_call) = phone.ring(CALLER).await;
        let (entered, release) = phone.modem.hold_next_accept();

        let (answered, hung_up) = tokio::join!(phone.answer(&ringing), async {
            entered.notified().await;
            let h = tokio::spawn({
                let service = Arc::clone(&phone.service);
                let id = ringing.call_id.clone();
                async move { service.hangup(&id, person("phone")).await }
            });
            tokio::time::sleep(Duration::from_millis(40)).await;
            release.notify_one();
            h.await.unwrap()
        });

        assert_eq!(answered.unwrap().state, CallState::Active);
        let ended = hung_up.expect("hangup while modem accepts must end the call");
        assert_eq!(
            ended.state,
            CallState::Ended {
                reason: CallEndReason::HungUp
            }
        );
        assert_eq!(phone.state_of(&modem_call), ModemCallState::Terminated);
        assert!(phone
            .modem
            .hangup_history()
            .iter()
            .any(|(_, id)| id == &modem_call));
        assert!(phone.service.open_calls().is_empty());
    }

    // Moment 3: hang-up arrives JUST AFTER the modem took the answer.
    {
        let phone = Phone::new("hangup-just-after-modem-accept").await;
        let (ringing, modem_call) = phone.ring(CALLER).await;
        assert_eq!(
            phone.answer(&ringing).await.unwrap().state,
            CallState::Active
        );
        let ended = phone
            .service
            .hangup(&ringing.call_id, person("phone"))
            .await
            .expect("hangup just after answer must succeed");
        assert_eq!(
            ended.state,
            CallState::Ended {
                reason: CallEndReason::HungUp
            }
        );
        assert_eq!(phone.state_of(&modem_call), ModemCallState::Terminated);
        assert!(phone
            .modem
            .hangup_history()
            .iter()
            .any(|(_, id)| id == &modem_call));
        assert!(phone.service.open_calls().is_empty());
    }
}

#[tokio::test]
async fn a_remote_answer_also_takes_the_call_listed_again() {
    let phone = Phone::new("answer-again-remote").await;
    let (ringing, first) = phone.ring(CALLER).await;
    phone.modem.refuse_accepts([listed_again_as(&[CALLER])]);

    let answered = phone
        .service
        .answer_for_remote(&ringing.call_id, person("desk"))
        .await
        .unwrap();

    assert_eq!(answered.state, CallState::Active);
    assert_eq!(phone.modem.accept_history(), [first.clone(), next(&first)]);
    assert_eq!(phone.service.active_calls()[0].call.id, next(&first));
}

#[cfg(unix)]
#[test]
fn the_modems_reason_is_logged_without_a_phone_number() {
    use std::os::unix::fs::PermissionsExt as _;
    crate::test_support::isolated_env_test!();
    let path = crate::logging::init_process_logger("answer-reason-test").unwrap();
    let dir = TestTempDir::new("answer-again-reason");
    let mmcli = dir.path().join("mmcli");
    std::fs::write(
        &mmcli,
        "#!/bin/sh\necho \"error: couldn't accept the call +15550101999: QMI protocol error (14): 'CallFailed'\" >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&mmcli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let backend =
        MmcliModemBackend::with_binary(mmcli.display().to_string(), Duration::from_secs(5));

    let error = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(backend.accept_call("0", "5"))
        .unwrap_err();

    drop(crate::logging::ProcessLogGuard);
    let logged = std::fs::read_to_string(path).unwrap();
    assert!(
        logged.contains("QMI protocol error (14): 'CallFailed'"),
        "{logged}"
    );
    assert!(!logged.contains("15550101999"));
    assert!(
        !error.to_string().contains("QMI"),
        "the person gets plain words: {error}"
    );
}

/// Nobody knows whether an answer without a reply went through, so it is never tried a second time.
#[test]
fn row1794_only_a_refusal_gets_a_second_try() {
    let error = |code: &str| DaemonError::RelayTransport {
        operation: "calls",
        code: code.to_owned(),
        message: "test".to_owned(),
        retryable: true,
    };
    for no_reply in [
        "calls_modem_timeout",
        "calls_modem_unavailable",
        "calls_modem_exec_failed",
        "device_telephony_unreachable",
    ] {
        assert!(!answering::is_refusal(&error(no_reply)), "{no_reply}");
    }
    assert!(answering::is_refusal(&error("calls_modem_command_failed")));
}
