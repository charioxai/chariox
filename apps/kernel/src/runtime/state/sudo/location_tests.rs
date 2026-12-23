use super::tests::fixture;
use crate::local::{
    DeviceCommand, DeviceRequest, KernelConnectionClass, LocalDaemonRequest, LocationCommand as L,
};
use crate::runtime::command::KernelCommand;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn location_switches_belong_to_the_person_and_gate_agent_reads_without_cards() {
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
        assert!(ask(&agent, action.clone()).await.is_err());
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
