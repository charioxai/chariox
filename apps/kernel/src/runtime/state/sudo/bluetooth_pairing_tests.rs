//! Row 1079: a Bluetooth pairing asks the owner on one card every client shows, and BlueZ gets
//! the first answer. Nothing is trusted before a yes.
use super::tests::fixture;
use crate::device::bluetooth_tests::{comparing_phone, entering_phone, just_works_phone, Phone};
use crate::local::{
    BluetoothCommand, DeviceCommand, DeviceRequest, KernelConnectionClass, LocalDaemonRequest,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::RuntimeInteraction;

const KEYBOARD: &str = "AA:00:00:00:00:03";
const KEYBOARD_PATH: &str = "/org/bluez/hci0/dev_AA_00_00_00_00_03";

fn pair() -> DeviceCommand {
    DeviceCommand::Bluetooth(BluetoothCommand::Pair {
        address: KEYBOARD.into(),
    })
}

fn caller(class: KernelConnectionClass) -> KernelCommand {
    let request = LocalDaemonRequest::Device(DeviceRequest { command: pair() });
    let mut caller = KernelCommand::from_local_request("bluetooth-owner", None, None, &request);
    caller.caller.connection_class = Some(class);
    caller
}

/// The owner's open pairing card, once it is up.
async fn card(
    state: &crate::runtime::state::KernelRuntimeState,
    owner: &str,
) -> RuntimeInteraction {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some((_, _, card)) = state
                .open_kernel_wide_inbox_interactions(owner)
                .into_iter()
                .find(|(_, _, card)| card.title() == Some("Pair Keyboard K380?"))
            {
                break card;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the pairing card")
}

fn trusted(phone: &Phone) -> bool {
    phone
        .bluez_log()
        .contains(&format!("Trusted true {KEYBOARD_PATH}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owners_card_shows_the_code_and_its_pair_answer_reaches_bluez() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = comparing_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let caller = caller(KernelConnectionClass::Terminal);

    let answer = async {
        let card = card(state, &owner).await;
        assert_eq!(card.card_type(), "card_action");
        assert_eq!(card.message(), "Check that Keyboard K380 shows 004321.");
        let choices: Vec<_> = card
            .choices()
            .iter()
            .map(|c| c.label().to_owned())
            .collect();
        assert_eq!(choices, vec!["Pair", "Don't pair"]);
        assert!(!trusted(&phone), "nothing is trusted while the card waits");
        assert!(state
            .open_kernel_wide_inbox_interactions("another-owner")
            .is_empty());
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                card.id(),
                "pair",
                None,
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &caller, pair()),
        answer
    );

    result.unwrap();
    assert!(trusted(&phone));
    assert!(state.open_kernel_wide_inbox_interactions(&owner).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owners_dont_pair_answer_reaches_bluez_and_nothing_is_trusted() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = comparing_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let caller = caller(KernelConnectionClass::Terminal);

    let answer = async {
        let card = card(state, &owner).await;
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                card.id(),
                "do_not_pair",
                None,
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &caller, pair()),
        answer
    );

    let crate::local::DeviceResult::Bluetooth { bluetooth } = result.unwrap() else {
        panic!("expected the Bluetooth state");
    };
    let keyboard = bluetooth
        .devices
        .iter()
        .find(|d| d.address == KEYBOARD)
        .unwrap();
    assert!(!keyboard.paired);
    assert!(!trusted(&phone));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_pairing_waits_for_the_owners_card_before_bluez_is_asked() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = just_works_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let caller = caller(KernelConnectionClass::KernelAgent);

    let answer = async {
        let card = card(state, &owner).await;
        assert_eq!(
            card.message(),
            "An agent asks to pair Keyboard K380 with this machine."
        );
        assert!(
            !phone
                .bluez_log()
                .iter()
                .any(|entry| entry.starts_with("Pair")),
            "BlueZ is not asked before the owner answers"
        );
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                card.id(),
                "do_not_pair",
                None,
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &caller, pair()),
        answer
    );

    let refusal = result.unwrap_err();
    assert!(
        matches!(&refusal, crate::error::DaemonError::MachineRequest { code, .. } if code == "bluetooth_pairing_declined"),
        "{refusal:?}"
    );
    assert!(!phone
        .bluez_log()
        .iter()
        .any(|entry| entry.starts_with("Pair")));
    assert!(!trusted(&phone));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_pairing_the_owner_allows_pairs_and_trusts() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = just_works_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let caller = caller(KernelConnectionClass::KernelAgent);

    let answer = async {
        let card = card(state, &owner).await;
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                card.id(),
                "pair",
                None,
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &caller, pair()),
        answer
    );

    result.unwrap();
    assert!(trusted(&phone));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_code_the_owner_types_into_the_card_reaches_bluez() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = entering_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let caller = caller(KernelConnectionClass::Terminal);

    let answer = async {
        let card = card(state, &owner).await;
        assert_eq!(card.message(), "Enter the code Keyboard K380 shows.");
        // Clients take a typed reply only on a choice card.
        assert_eq!(card.kind(), crate::session::RuntimeInteractionKind::Choice);
        assert_eq!(card.custom_choice().map(|reply| reply.id()), Some("code"));
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                card.id(),
                "code",
                Some("004321"),
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &caller, pair()),
        answer
    );

    result.unwrap();
    assert!(trusted(&phone));
}
