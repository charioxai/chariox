// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2776: the person takes back the acceptance of an outside agent on the phone, while the laptop
//! that accepted it is silent.
use super::accepted_outside_agent::{
    its_machine_falls_silent, its_machine_speaks_again, On, Outside,
};
use super::*;
use crate::local::{
    GatewayKernel, GatewayKernelStatus, GatewayKernelUpdate, GatewayKernelVia, KernelAccessGrant,
    ListKernelAccessGrantsRequest, OnBehalfOf, RevokeKernelAccessGrantRequest,
};
use crate::room_exec::gateway_placement::{GrantedSend, SendFuture};
use crate::runtime::kernel_gateway::GatewayError;
use crate::session::DEFAULT_LOCAL_USER_ID;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const THE_AGENT: &str = "laptop:grant-there";

fn revoke(grant_id: Option<&str>) -> LocalDaemonRequest {
    LocalDaemonRequest::RevokeKernelAccessGrant(RevokeKernelAccessGrantRequest {
        grant_id: grant_id.map(Into::into),
    })
}

fn listed(answer: LocalDaemonResponse) -> Vec<KernelAccessGrant> {
    match answer {
        LocalDaemonResponse::KernelAccessGrantsListed { grants, .. } => grants,
        other => panic!("unexpected {other:?}"),
    }
}

fn agents_on_the_phone(rig: &Rig) -> Vec<String> {
    let list = LocalDaemonRequest::ListKernelAccessGrants(ListKernelAccessGrantsRequest {});
    listed(rig.harness.dispatch(list).unwrap())
        .into_iter()
        .map(|grant| grant.grant_id)
        .collect()
}

fn the_person_takes_back(rig: &Rig, grant_id: Option<&str>) -> usize {
    match rig.harness.dispatch(revoke(grant_id)).unwrap() {
        LocalDaemonResponse::KernelAccessRevoked { revoked } => revoked,
        other => panic!("unexpected {other:?}"),
    }
}

fn after_a_restart(rig: &Rig) {
    let state = rig.harness.runtime_state();
    *state.owned.kernel_access.lock().unwrap() = Default::default();
    state.restore_kernel_access_grants().unwrap();
}

#[test]
fn the_phone_lists_an_outside_agent_of_the_laptop_until_its_acceptance_ends() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-listed");
    assert!(agents_on_the_phone(&rig).is_empty());
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.asks(CallCommand::Status).unwrap();
    assert_eq!(agents_on_the_phone(&rig), [THE_AGENT]);
    its_machine_falls_silent(&rig);
    assert_eq!(agents_on_the_phone(&rig), [THE_AGENT], "it may come back");
    outside.is_no_longer_accepted();
    assert!(agents_on_the_phone(&rig).is_empty());
}

fn taken_back_after_a_restart(grant_id: Option<&str>) {
    let rig = Rig::new("outside-agent-listed-after-restart");
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.asks(CallCommand::Status).unwrap();
    after_a_restart(&rig);
    assert_eq!(agents_on_the_phone(&rig), [THE_AGENT]);

    assert!(the_person_takes_back(&rig, grant_id) >= 1);
    assert!(agents_on_the_phone(&rig).is_empty());
    outside.asks(CallCommand::Status).unwrap_err();
    after_a_restart(&rig);
    assert!(agents_on_the_phone(&rig).is_empty());
}

#[test]
fn after_a_restart_of_the_phone_the_agent_can_be_taken_back() {
    crate::test_support::isolated_env_test!();
    taken_back_after_a_restart(Some(THE_AGENT));
}

#[test]
fn after_a_restart_taking_back_all_access_includes_the_agents_of_the_laptop() {
    crate::test_support::isolated_env_test!();
    taken_back_after_a_restart(None);
}

/// The phone knows the agent again, but only the laptop's next word makes it accepted.
#[test]
fn after_a_restart_the_word_of_the_laptop_counts() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-word-after-restart");
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.asks(CallCommand::Status).unwrap();
    after_a_restart(&rig);
    let accepted_now = || {
        let state = rig.harness.runtime_state();
        let state = state.owned.kernel_access.lock().unwrap();
        state.remote_requesters[THE_AGENT].live(std::time::Instant::now())
    };
    assert!(!accepted_now());
    assert!(its_machine_speaks_again(&rig));
    assert!(accepted_now());

    outside.is_no_longer_accepted();
    assert!(agents_on_the_phone(&rig).is_empty());
    after_a_restart(&rig);
    assert!(agents_on_the_phone(&rig).is_empty());
}

#[test]
fn an_agent_forgotten_after_a_day_does_not_come_back_with_a_restart() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-forgotten");
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.asks(CallCommand::Status).unwrap();
    let two_days_on = std::time::Instant::now() + Duration::from_secs(2 * 24 * 60 * 60);
    rig.harness
        .runtime_state()
        .sweep_silent_machines(two_days_on);
    assert!(agents_on_the_phone(&rig).is_empty());
    after_a_restart(&rig);
    assert!(agents_on_the_phone(&rig).is_empty());

    outside.asks(CallCommand::Status).unwrap();
    after_a_restart(&rig);
    assert_eq!(agents_on_the_phone(&rig), [THE_AGENT], "it came again");
}

fn taken_back_while_the_laptop_is_silent(grant_id: Option<&str>) {
    let rig = Rig::new("outside-agent-taken-back");
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.has_a_call_made();
    its_machine_falls_silent(&rig);
    assert_eq!(rig.open_calls().len(), 1, "silence alone does not end it");

    assert!(the_person_takes_back(&rig, grant_id) >= 1);
    rig.until("the call is over", || rig.open_calls().is_empty());
    assert!(agents_on_the_phone(&rig).is_empty());

    // The laptop is back and still says that the agent is accepted: that does not count here.
    assert!(!its_machine_speaks_again(&rig));
    outside.asks(CallCommand::Status).unwrap_err();
    after_a_restart(&rig);
    outside.asks(CallCommand::Status).unwrap_err();
    assert!(agents_on_the_phone(&rig).is_empty());
}

#[test]
fn taken_back_on_the_phone_ends_the_call_at_once_and_for_good() {
    crate::test_support::isolated_env_test!();
    taken_back_while_the_laptop_is_silent(Some(THE_AGENT));
}

#[test]
fn taking_back_all_access_on_the_phone_includes_the_agents_of_the_laptop() {
    crate::test_support::isolated_env_test!();
    taken_back_while_the_laptop_is_silent(None);
}

#[test]
fn a_guest_neither_sees_it_nor_takes_it_back() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-and-a-guest");
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.has_a_call_made();
    let list = LocalDaemonRequest::ListKernelAccessGrants(ListKernelAccessGrantsRequest {});
    if let Ok(answer) = rig.harness.dispatch_as_user("a-guest", list) {
        assert!(listed(answer).is_empty());
    }
    for grant_id in [Some(THE_AGENT), None] {
        let _ = rig.harness.dispatch_as_user("a-guest", revoke(grant_id));
    }
    assert_eq!(rig.open_calls().len(), 1);
    outside.asks(CallCommand::Status).unwrap();
}

/// The tablet heard of it before the agent ever came there.
#[test]
fn another_machine_of_the_person_passes_it_on() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-word-of-the-tablet");
    let tablet = OnBehalfOf {
        origin_kernel: "tablet".into(),
        origin_name: None,
        grant_id: format!("owner:{DEFAULT_LOCAL_USER_ID}"),
        harness: "Chariox".into(),
        assistant: false,
        person_asked: false,
        owners_consent: None,
        agent_id: None,
    };
    rig.harness
        .dispatch_on_behalf_of(&tablet, "from-the-tablet", revoke(Some(THE_AGENT)))
        .unwrap();
    Outside::accepted_on(&rig, On::AnotherMachine)
        .asks(CallCommand::Status)
        .unwrap_err();
}

/// Another machine of the person: what the phone asked it to take back.
#[derive(Default)]
struct Machine {
    reachable: AtomicBool,
    heard: Mutex<Vec<String>>,
}

impl Machine {
    fn named(name: &str) -> Arc<Self> {
        let machine = Arc::new(Self::default());
        crate::runtime::state::job_compute::stand_in_kernels()
            .lock()
            .unwrap()
            .insert(name.into(), machine.clone());
        machine
    }

    fn is_reachable(&self) {
        self.reachable.store(true, Ordering::SeqCst);
    }

    fn heard(&self) -> Vec<String> {
        self.heard.lock().unwrap().clone()
    }
}

impl GrantedSend for Machine {
    fn send<'a>(&'a self, _command_id: String, request: &'a LocalDaemonRequest) -> SendFuture<'a> {
        Box::pin(async move {
            if !self.reachable.load(Ordering::SeqCst) {
                return Err(GatewayError::Offline {
                    name: "machine".into(),
                });
            }
            let LocalDaemonRequest::RevokeKernelAccessGrant(revoke) = request else {
                panic!("unexpected {request:?}");
            };
            let grant_id = revoke.grant_id.clone().expect("never all access");
            self.heard.lock().unwrap().push(grant_id);
            Ok(serde_json::json!({"KernelAccessRevoked": {"revoked": 1}}))
        })
    }
}

fn online(name: &str) -> GatewayKernel {
    GatewayKernel {
        name: name.into(),
        kernel_id: name.into(),
        label: name.into(),
        machine_id: format!("machine-{name}"),
        machine_alias: None,
        status: GatewayKernelStatus::Online,
        last_seen_ms: 1,
        gateway_ready: true,
        via: GatewayKernelVia::SelfHosted,
        protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
        update: GatewayKernelUpdate::Current,
        approved_by: None,
    }
}

#[test]
fn the_other_machines_hear_it_at_once_and_the_laptop_as_soon_as_it_speaks() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-passed-on");
    let (laptop, tablet) = (Machine::named("laptop"), Machine::named("tablet"));
    tablet.is_reachable();
    rig.harness
        .router_for_test()
        .kernel_gateway()
        .set_test_kernels_override(Some(vec![online("tablet")]));
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.has_a_call_made();
    its_machine_falls_silent(&rig);

    the_person_takes_back(&rig, Some(THE_AGENT));
    rig.until("the tablet heard it", || !tablet.heard().is_empty());
    assert_eq!(tablet.heard(), [THE_AGENT]);
    assert!(laptop.heard().is_empty());

    laptop.is_reachable();
    outside.asks(CallCommand::Status).unwrap_err();
    rig.until("the laptop heard it", || !laptop.heard().is_empty());
    assert_eq!(laptop.heard(), ["grant-there"], "its own name for it");

    // Said once: nothing is left to say.
    outside.asks(CallCommand::Status).unwrap_err();
    rig.harness
        .block_on_test_task(async { tokio::time::sleep(Duration::from_millis(300)).await });
    assert_eq!((laptop.heard().len(), tablet.heard().len()), (1, 1));
}

#[test]
fn what_the_laptop_did_not_hear_before_a_restart_it_hears_after() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("outside-agent-told-after-restart");
    let laptop = Machine::named("laptop");
    let outside = Outside::accepted_on(&rig, On::AnotherMachine);
    outside.asks(CallCommand::Status).unwrap();
    the_person_takes_back(&rig, Some(THE_AGENT));

    after_a_restart(&rig);
    laptop.is_reachable();
    let gateway = rig.harness.router_for_test().kernel_gateway().clone();
    rig.harness
        .block_on_test_task(async move { gateway.resume_taken_back() });
    rig.until("the laptop heard it", || !laptop.heard().is_empty());

    let state = rig.harness.runtime_state();
    rig.until("nothing is left to say", || {
        state.taken_back_to_pass_on().is_empty()
    });
    after_a_restart(&rig);
    assert!(state.taken_back_to_pass_on().is_empty());
    outside.asks(CallCommand::Status).unwrap_err();
}
