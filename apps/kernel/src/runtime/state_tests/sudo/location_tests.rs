use super::tests::fixture;
use crate::local::{
    DeviceCommand, DeviceRequest, KernelConnectionClass, LocalDaemonRequest, LocationCommand as L,
};
use crate::runtime::command::KernelCommand;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn location_switches_are_the_owners_and_their_agents_and_gate_agent_reads_without_cards() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let owner = state.kernel_owner_user_id();
    let services = state.device_services();
    let device = DeviceCommand::Location;
    let request = LocalDaemonRequest::Device(DeviceRequest {
        command: device(L::Status {}),
    });
    let mut person = KernelCommand::from_local_request("location-owner", None, None, &request);
    person.caller.connection_class = Some(KernelConnectionClass::Terminal);
    person.caller.user_id = Some(owner.clone());
    let mut agent = KernelCommand::from_local_request("location-agent", None, None, &request);
    let reach = state.reach_caller_for_run(f.run.id()).unwrap();
    state.act_as_owner_agent(&reach, &mut agent, &request);
    let ask = |actor, action| state.device_request_for_caller(services, actor, device(action));
    for action in [
        L::SetEnabled { enabled: true },
        L::SetAgents { allowed: true },
    ] {
        ask(&agent, action.clone()).await.unwrap();
        ask(&person, action).await.unwrap();
    }
    let track = || L::Track { offset: 0 };
    assert!(ask(&agent, track())
        .await
        .unwrap_err()
        .to_string()
        .contains("Start tracking"));
    ask(&person, L::SetAgents { allowed: false }).await.unwrap();
    assert!(ask(&agent, track())
        .await
        .unwrap_err()
        .to_string()
        .contains("access is off"));
    assert!(ask(&agent, L::Current {}).await.is_err());
    assert!(ask(&agent, L::Start { interval_s: 5 }).await.is_err());
    assert!(state.passkey_prompts_for(&owner).is_empty());
}

/// Row 2776: the owner's switch lets their agents read the location, not whoever writes to one of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_of_the_owner_reads_no_location_on_a_guests_words() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let request = LocalDaemonRequest::Device(DeviceRequest {
        command: DeviceCommand::Location(L::Status {}),
    });
    let mut agent = KernelCommand::from_local_request("location-agent", None, None, &request);
    let reach = state.reach_caller_for_run(f.run.id()).unwrap();
    state.act_as_owner_agent(&reach, &mut agent, &request);
    let ask = |action| {
        let services = state.device_services();
        state.device_request_for_caller(services, &agent, DeviceCommand::Location(action))
    };
    for switch in [
        L::SetEnabled { enabled: true },
        L::SetAgents { allowed: true },
    ] {
        ask(switch).await.unwrap();
    }
    super::owner_consent_tests::the_owner_writes(&f).await;
    let said = ask(L::Track { offset: 0 }).await.unwrap_err().to_string();
    assert!(said.contains("Start tracking"), "it may read: {said}");

    super::owner_consent_tests::a_guest_writes(&f);
    for read in [
        L::Current {},
        L::Summary {},
        L::Start { interval_s: 5 },
        L::Track { offset: 0 },
    ] {
        let said = ask(read.clone()).await.unwrap_err().to_string();
        assert!(
            said.contains("Use Location from the device"),
            "{read:?}: {said}"
        );
    }
}

/// An accepted outside agent and an agent on another machine have no run here. They read the
/// location all the same, under the owner's switch for agents; a guest's agent never does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_without_a_run_here_read_the_location_under_the_owners_switch() {
    use crate::runtime::command::ForwardedAgent;
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let services = state.device_services();
    let request = LocalDaemonRequest::Device(DeviceRequest {
        command: DeviceCommand::Location(L::Status {}),
    });
    let mut person = KernelCommand::from_local_request("location-owner", None, None, &request);
    person.caller.connection_class = Some(KernelConnectionClass::Terminal);
    person.caller.user_id = Some(state.kernel_owner_user_id());
    let mut accepted = person.clone();
    accepted.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
    accepted.caller.caller_id = state.insert_access_grant_for_test(&f.request.session_id);
    let there = |grant_id: &str, owners_consent| {
        let sender = crate::local::OnBehalfOf {
            origin_kernel: "laptop".into(),
            origin_name: Some("Laptop".into()),
            grant_id: grant_id.into(),
            harness: "claude".into(),
            assistant: false,
            person_asked: false,
            owners_consent,
            agent_id: None,
        };
        let mut command = accepted.clone();
        command.caller.caller_kind = crate::runtime::command::KernelCallerKind::RemoteClient;
        command.caller.caller_id = grant_id.into();
        command.forwarded_for_agent = Some(ForwardedAgent::of(&sender));
        command
    };
    let read = |caller: KernelCommand| async move {
        let track = DeviceCommand::Location(L::Track { offset: 0 });
        let answer = state.device_request_for_caller(services, &caller, track);
        answer.await.unwrap_err().to_string()
    };
    let agents = [
        accepted.clone(),
        there("outside-grant", Some(true)),
        there("reach:run-there", Some(true)),
    ];
    let strangers = [
        there("outside-grant", Some(false)),
        there("reach:run-there", Some(false)),
        there("reach:run-there", None),
    ];
    for (allowed, answer) in [(false, "access is off"), (true, "Start tracking")] {
        for switch in [L::SetEnabled { enabled: true }, L::SetAgents { allowed }] {
            state
                .device_request_for_caller(services, &person, DeviceCommand::Location(switch))
                .await
                .unwrap();
        }
        for agent in &agents {
            let said = read(agent.clone()).await;
            assert!(said.contains(answer), "{allowed}: {said}");
        }
        for stranger in &strangers {
            let said = read(stranger.clone()).await;
            assert!(said.contains("Use Location from the device"), "{said}");
        }
    }
}

/// The Camera's switch and its exceptions are per agent, and an agent's camera call names only its
/// run (row 1769).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_camera_call_counts_as_the_agent_whose_run_makes_it() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let request = LocalDaemonRequest::Device(DeviceRequest {
        command: DeviceCommand::Camera(crate::local::CameraCommand::Status {}),
    });
    let person = KernelCommand::from_local_request("camera-owner", None, None, &request);
    let mut agent = KernelCommand::from_local_request("camera-agent", None, None, &request);
    let reach = state.reach_caller_for_run(f.run.id()).unwrap();
    state.act_as_owner_agent(&reach, &mut agent, &request);
    assert_eq!(state.calling_agent(&agent), reach.agent_id);
    assert_eq!(state.calling_agent(&person), "");
}
