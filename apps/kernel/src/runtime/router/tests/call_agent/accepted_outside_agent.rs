// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2776: what an outside agent has running on the phone ends when the owner takes its acceptance
//! back. What the person has in hand goes on.
use super::*;
use crate::local::{CallAudioOwner, KernelConnectionClass};
use crate::runtime::command::KernelCaller;
use crate::session::DEFAULT_LOCAL_USER_ID;

#[derive(Clone, Copy, Debug)]
pub(super) enum On {
    ThisMachine,
    /// Its kernel forwards for it and says that the owner accepted it.
    AnotherMachine,
}

pub(super) struct Outside<'a> {
    rig: &'a Rig,
    on: On,
    grant: String,
    asked: std::cell::Cell<u32>,
}

impl<'a> Outside<'a> {
    fn accepted(rig: &'a Rig) -> Self {
        Self::accepted_on(rig, On::ThisMachine)
    }

    pub(super) fn accepted_on(rig: &'a Rig, on: On) -> Self {
        let grant = match on {
            On::ThisMachine => rig
                .harness
                .runtime_state()
                .insert_access_grant_for_test(&rig.session_id),
            On::AnotherMachine => "grant-there".into(),
        };
        Self {
            rig,
            on,
            grant,
            asked: Default::default(),
        }
    }

    fn sends(&self, request: LocalDaemonRequest) -> Result<LocalDaemonResponse, String> {
        match self.on {
            On::ThisMachine => {
                let mut caller = KernelCaller::default()
                    .with_connection_class(KernelConnectionClass::ExternalAgent);
                caller.caller_id = self.grant.clone();
                caller.user_id = Some(DEFAULT_LOCAL_USER_ID.into());
                self.rig
                    .harness
                    .dispatch_with_caller(request, caller)
                    .map_err(|error| error.to_string())
            }
            On::AnotherMachine => {
                self.asked.set(self.asked.get() + 1);
                let sender = crate::local::test_support::outside_agent_there(Some(true));
                let command = format!("from-the-laptop-{}", self.asked.get());
                self.rig
                    .harness
                    .dispatch_on_behalf_of(&sender, &command, request)
                    .map(|answer| serde_json::from_value(answer).expect("a kernel answer"))
            }
        }
    }

    pub(super) fn asks(&self, command: CallCommand) -> Result<CallResult, String> {
        match self.sends(LocalDaemonRequest::Call(CallRequest { command }))? {
            LocalDaemonResponse::Call { result } => Ok(result),
            other => panic!("unexpected {other:?}"),
        }
    }

    pub(super) fn has_a_call_made(&self) -> CallSnapshot {
        match self.asks(a_requested_call()).unwrap() {
            CallResult::CallRequested { call, .. } => *call,
            other => panic!("unexpected {other:?}"),
        }
    }

    pub(super) fn is_no_longer_accepted(&self) {
        match self.on {
            On::ThisMachine => {
                let state = self.rig.harness.runtime_state();
                let grant = self.grant.clone();
                self.rig.harness.block_on_test_task(async move {
                    state
                        .revoke_kernel_access(
                            Some(DEFAULT_LOCAL_USER_ID),
                            Some(&grant),
                            "test_done",
                        )
                        .unwrap()
                });
            }
            // Its kernel says so.
            On::AnotherMachine => {
                self.sends(LocalDaemonRequest::RevokeKernelAccessGrant(
                    crate::local::RevokeKernelAccessGrantRequest {
                        grant_id: Some(self.grant.clone()),
                    },
                ))
                .unwrap();
            }
        }
    }
}

fn a_requested_call() -> CallCommand {
    CallCommand::RequestCall {
        number: "+49301234567".into(),
        goal: "Ask for the opening hours.".into(),
        requester: None,
    }
}

fn the_agent() -> CallHandlerChoice {
    CallHandlerChoice::Agent {
        instruction: "Ask for the opening hours.".into(),
    }
}

fn the_other_side_answers(rig: &Rig) {
    let (modem, _) = rig.harness.runtime_state().calls().test_parts();
    let dialled = harness_calls(rig, &modem);
    modem.remote_answer("0", &dialled).unwrap();
    rig.signal(ModemSignal::Calls);
    rig.until("the call is active", || {
        rig.open_calls()
            .first()
            .is_some_and(|call| call.state == CallState::Active)
    });
}

#[test]
fn it_may_not_even_ask_about_calls_once_it_is_no_longer_accepted() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-call-status");
    let outside = Outside::accepted(&rig);
    outside.asks(CallCommand::Status).unwrap();
    outside.is_no_longer_accepted();
    outside.asks(CallCommand::Status).unwrap_err();
}

/// Every way to put the phone's call agent on a call, from this machine and from another one.
fn a_call_of_the_agent_ends_with_the_acceptance(on: On, command: fn(&Rig) -> CallCommand) {
    let rig = Rig::new("outside-agent-call-agent");
    let outside = Outside::accepted_on(&rig, on);
    let command = command(&rig);
    outside.asks(command).unwrap();
    assert!(matches!(
        rig.open_calls().remove(0).handler,
        CallHandler::Agent { .. }
    ));
    outside.is_no_longer_accepted();
    rig.until("the call is over", || rig.open_calls().is_empty());
}

macro_rules! ends_with_the_acceptance {
    ($($here:ident, $there:ident: $command:expr;)*) => {$(
        #[test]
        fn $here() {
            crate::test_support::isolated_env_test!();
            a_call_of_the_agent_ends_with_the_acceptance(On::ThisMachine, $command);
        }

        #[test]
        fn $there() {
            crate::test_support::isolated_env_test!();
            a_call_of_the_agent_ends_with_the_acceptance(On::AnotherMachine, $command);
        }
    )*};
}

ends_with_the_acceptance! {
    a_call_it_requested_ends, a_call_it_requested_from_another_machine_ends:
        |_| a_requested_call();
    a_call_it_placed_for_the_agent_ends, a_call_it_placed_from_another_machine_ends:
        |_| CallCommand::Place {
            number: "+49301234567".into(),
            handler: the_agent(),
        };
    a_call_it_let_the_agent_answer_ends, a_call_it_had_answered_from_another_machine_ends:
        |rig| CallCommand::Answer {
            call_id: rig.ring("+12025550123").call_id,
            handler: the_agent(),
        };
    a_call_it_handed_to_the_agent_ends, a_call_it_handed_over_from_another_machine_ends:
        |rig| CallCommand::HandToAgent {
            call_id: rig.person_talks("+12025550123").call_id,
            instruction: String::new(),
        };
}

/// The machine that accepted the agent stops saying that it still is.
pub(super) fn its_machine_falls_silent(rig: &Rig) {
    (rig.harness
        .runtime_state()
        .owned
        .kernel_access
        .lock()
        .unwrap())
    .remote_requesters
    .values_mut()
    .for_each(|remote| remote.lease_until = std::time::Instant::now());
    the_kernel_looks_again(rig);
}

fn the_kernel_looks_again(rig: &Rig) {
    let state = rig.harness.runtime_state();
    rig.harness.block_on_test_task(async move {
        state.pump_kernel_access();
        tokio::time::sleep(Duration::from_millis(300)).await;
    });
}

/// Its machine says again that the agent is accepted: whether the phone still wants to know.
pub(super) fn its_machine_speaks_again(rig: &Rig) -> bool {
    let sender = crate::local::test_support::outside_agent_there(Some(true));
    let state = rig.harness.runtime_state();
    rig.harness
        .block_on_test_task(async move { state.renew_remote_kernel_sudo(&sender) })
}

/// Silence is not a word that the acceptance ended, and the phone's own call agent needs nothing
/// from that machine.
#[test]
fn a_call_of_the_phones_agent_goes_on_while_the_other_machine_is_silent() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-silent-machine");
    let call = Outside::accepted_on(&rig, On::AnotherMachine).has_a_call_made();
    its_machine_falls_silent(&rig);
    let open = rig.open_calls().remove(0);
    assert_eq!(open.call_id, call.call_id);
    assert!(matches!(open.handler, CallHandler::Agent { .. }));
}

#[test]
fn the_word_that_it_is_no_longer_accepted_ends_the_call_also_after_a_silence() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-late-word");
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.has_a_call_made();
    its_machine_falls_silent(&rig);
    assert_eq!(rig.open_calls().len(), 1);
    outside.is_no_longer_accepted();
    rig.until("the call is over", || rig.open_calls().is_empty());
}

/// Only a machine that is told so goes on watching the acceptance and reports its end.
#[test]
fn a_machine_that_speaks_again_is_heard() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-speaks-again");
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    let call = outside.has_a_call_made();
    its_machine_falls_silent(&rig);
    assert!(its_machine_speaks_again(&rig));

    rig.call(CallCommand::Hangup {
        call_id: call.call_id,
    });
    rig.until("the call is over", || rig.open_calls().is_empty());
    its_machine_falls_silent(&rig);
    assert!(its_machine_speaks_again(&rig), "still accepted there");
    outside.is_no_longer_accepted();
    assert!(!its_machine_speaks_again(&rig));
}

/// The sound comes from the silent machine: the person has their call back on the phone.
#[test]
fn call_audio_on_a_machine_that_falls_silent_goes_back_to_the_phone() {
    crate::test_support::isolated_env_test!();
    call_audio_goes_back(On::AnotherMachine, |outside| {
        its_machine_falls_silent(outside.rig)
    });
}

#[test]
fn a_call_the_person_took_over_goes_on() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-call-taken-over");
    let outside = Outside::accepted(&rig);
    let call = outside.has_a_call_made();
    the_other_side_answers(&rig);
    rig.call(CallCommand::TakeOver {
        call_id: call.call_id.clone(),
    });

    outside.is_no_longer_accepted();
    rig.harness
        .block_on_test_task(async { tokio::time::sleep(Duration::from_millis(300)).await });
    let open = rig.open_calls().remove(0);
    assert_eq!(
        (open.call_id, open.state, open.handler),
        (call.call_id, CallState::Active, CallHandler::Person)
    );
}

#[test]
fn call_audio_it_holds_goes_back_to_the_phone_and_the_call_goes_on() {
    crate::test_support::isolated_env_test!();
    call_audio_goes_back(On::ThisMachine, |outside| outside.is_no_longer_accepted());
}

#[test]
fn call_audio_it_holds_on_another_machine_goes_back_to_the_phone() {
    crate::test_support::isolated_env_test!();
    call_audio_goes_back(On::AnotherMachine, |outside| {
        outside.is_no_longer_accepted()
    });
}

fn call_audio_goes_back(on: On, ends: fn(&Outside)) {
    let rig = Rig::new("outside-agent-call-audio");
    let outside = Outside::accepted_on(&rig, on);
    rig.call(CallCommand::Place {
        number: "+491701234567".into(),
        handler: CallHandlerChoice::Person,
    });
    the_other_side_answers(&rig);
    let call_id = rig.open_calls().remove(0).call_id;
    let attached = outside.asks(CallCommand::AttachAudio {
        call_id: call_id.clone(),
    });
    let CallResult::AudioAttached { stream_id, .. } = attached.unwrap() else {
        panic!("the call audio is attached");
    };
    assert_eq!(
        rig.open_calls().remove(0).audio_owner,
        Some(CallAudioOwner::Remote { stream_id })
    );

    ends(&outside);
    rig.until("the phone has the call audio again", || {
        rig.open_calls()
            .first()
            .is_some_and(|call| call.audio_owner == Some(CallAudioOwner::Phone))
    });
    assert_eq!(rig.open_calls().remove(0).state, CallState::Active);
}
