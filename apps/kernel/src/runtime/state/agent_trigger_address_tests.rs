//! Row 2000: the local address of an agent carries a key that only its owner is told.
use super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt;
use super::*;
use crate::session::{AgentTrigger, AgentTriggerBusyPolicy, AgentTriggerSource, RuntimeSession};

fn key(trigger: &AgentTrigger) -> String {
    let AgentTriggerSource::Http { ingress_id, .. } = trigger.source() else {
        panic!("an HTTP trigger");
    };
    ingress_id.clone()
}

fn create(runtime: &KernelRuntimeState, room: &str, agent: &str) -> AgentTrigger {
    let options = crate::session::AgentHttpOptions::from_request(Default::default()).unwrap();
    let port = std::num::NonZeroU16::new(32123).unwrap();
    let mut sessions = runtime.owned.session_store.write();
    sessions
        .create_agent_http_trigger(
            room,
            agent,
            "local",
            port,
            options,
            AgentTriggerBusyPolicy::Queue,
            None,
        )
        .unwrap()
}

#[tokio::test]
async fn row2000_every_address_has_its_own_key_which_is_not_the_triggers_id() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let (one, two) = (
        create(&runtime, &room, &agent),
        create(&runtime, &room, &agent),
    );
    assert_ne!(key(&one), key(&two));
    for trigger in [&one, &two] {
        assert_eq!(key(trigger).len(), 43, "256 bits");
        assert!(!key(trigger).contains(trigger.id()));
    }
    runtime.key_guessable_agent_addresses();
    let kept = runtime.owned.session_snapshot(&room).unwrap();
    assert_eq!(key(&kept.agent_triggers()[0]), key(&one), "a key stays");
}

#[tokio::test]
async fn row2000_an_address_of_an_earlier_kernel_gets_a_key_once_and_keeps_it() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let made = create(&runtime, &room, &agent);
    let stored = |runtime: &KernelRuntimeState| -> AgentTrigger {
        let session = runtime.owned.session_snapshot(&room).unwrap();
        let session: RuntimeSession =
            serde_json::from_value(serde_json::to_value(&session).unwrap()).unwrap();
        session.agent_triggers()[0].clone()
    };
    runtime
        .owned
        .session_store
        .write()
        .replace_agent_trigger_for_test(&room, made.clone().with_guessable_address());
    assert_eq!(key(&stored(&runtime)), made.id());

    runtime.key_guessable_agent_addresses();
    let first = key(&stored(&runtime));
    assert_eq!(first.len(), 43);
    assert_eq!(stored(&runtime).id(), made.id(), "the trigger is the same");
    runtime.key_guessable_agent_addresses();
    assert_eq!(key(&stored(&runtime)), first);
}
