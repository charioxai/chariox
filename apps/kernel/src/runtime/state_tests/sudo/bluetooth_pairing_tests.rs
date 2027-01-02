// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1079 & Row 2248: the owner and the owner's own agents pair Bluetooth devices without a
//! pre-pair confirmation card, and the owner's own agents can answer a device-initiated code or
//! confirmation card. So can an outside agent while the owner accepts it (row 2776). Other outside
//! agents and guests still wait for the owner's yes and cannot answer pairing cards. Nothing is
//! trusted before pairing finishes.
use super::tests::fixture;
use crate::device::bluetooth_tests::{comparing_phone, entering_phone, just_works_phone, Phone};
use crate::local::{
    BluetoothCommand, DeviceCommand, DeviceRequest, KernelConnectionClass, LocalDaemonRequest,
    RespondToInteractionRequest,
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

fn guest_caller(class: KernelConnectionClass) -> KernelCommand {
    let mut cmd = caller(class);
    cmd.caller.user_id = Some("room-guest-user".into());
    cmd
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
async fn an_owners_agent_just_works_pairing_pairs_and_trusts_with_no_card() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = just_works_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let caller = caller(KernelConnectionClass::KernelAgent);

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        state.device_request_for_caller(&phone.services, &caller, pair()),
    )
    .await
    .expect("owner's agent pairing must not stall waiting on a pre-pair card")
    .unwrap();

    assert!(trusted(&phone));
    assert!(
        state.open_kernel_wide_inbox_interactions(&owner).is_empty(),
        "no pre-pair confirmation card should be raised for an owner's agent pairing"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_owners_agent_can_answer_a_bluetooth_devices_code_and_confirmation_card() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let owner = state.owned.config_projection.local_owner_user_id();
    let agent_caller = caller(KernelConnectionClass::KernelAgent);

    // 1. Hardware asks to enter a PIN/code: the owner's agent answers via chariox_kernel_request.
    let phone = entering_phone().await;
    let answer_code = async {
        let open = card(state, &owner).await;
        assert_eq!(open.message(), "Enter the code Keyboard K380 shows.");
        let answered = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox_kernel_request",
                serde_json::json!({
                    "request": {
                        "RespondToInteraction": {
                            "session_id": ACCESS_INTERACTION_SCOPE,
                            "interaction_id": open.id(),
                            "choice_id": "code",
                            "custom_reply": "004321"
                        }
                    }
                }),
            )
            .await;
        assert!(
            answered.as_ref().is_ok_and(|res| res.ok),
            "owner's agent should be allowed to answer a Bluetooth device PIN card: {answered:?}"
        );
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &agent_caller, pair()),
        answer_code
    );
    let crate::local::DeviceResult::Bluetooth { bluetooth } = result.unwrap() else {
        panic!("expected the Bluetooth state");
    };
    assert!(bluetooth
        .devices
        .iter()
        .any(|d| d.address == KEYBOARD && d.paired));
    assert!(trusted(&phone));

    // 2. Hardware asks to confirm a displayed passkey: the owner's agent can confirm it too.
    let phone = comparing_phone().await;
    let answer_compare = async {
        let open = card(state, &owner).await;
        assert_eq!(open.message(), "Check that Keyboard K380 shows 004321.");
        let answered = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox_kernel_request",
                serde_json::json!({
                    "request": {
                        "RespondToInteraction": {
                            "session_id": ACCESS_INTERACTION_SCOPE,
                            "interaction_id": open.id(),
                            "choice_id": "pair"
                        }
                    }
                }),
            )
            .await;
        assert!(
            answered.as_ref().is_ok_and(|res| res.ok),
            "owner's agent should be allowed to confirm a Bluetooth device passkey card: {answered:?}"
        );
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &agent_caller, pair()),
        answer_compare
    );
    result.unwrap();
    assert!(trusted(&phone));

    // 3. Non-Bluetooth access cards in ACCESS_INTERACTION_SCOPE remain terminal-only.
    let refused = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({
                "request": {
                    "RespondToInteraction": {
                        "session_id": ACCESS_INTERACTION_SCOPE,
                        "interaction_id": "access-grant-decision-1",
                        "choice_id": "allow"
                    }
                }
            }),
        )
        .await;
    assert!(
        refused.is_err(),
        "non-Bluetooth access cards must remain terminal-only: {refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unaccepted_external_agents_pairing_waits_for_the_owners_card_and_cannot_answer_codes() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = just_works_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let ext_caller = caller(KernelConnectionClass::ExternalAgent);

    let answer = async {
        let open = card(state, &owner).await;
        assert_eq!(
            open.message(),
            "An agent asks to pair Keyboard K380 with this machine."
        );
        assert!(
            !phone
                .bluez_log()
                .iter()
                .any(|entry| entry.starts_with("Pair")),
            "BlueZ is not asked before the owner answers for an external agent"
        );
        // External agent cannot answer its own Bluetooth pairing card.
        let answer_req = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: ACCESS_INTERACTION_SCOPE.into(),
            interaction_id: open.id().into(),
            choice_id: "pair".into(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        });
        let mut ext_answer =
            KernelCommand::from_local_request("ext-answer", None, None, &answer_req);
        ext_answer.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
        assert!(
            f.router.dispatch(ext_answer, answer_req).await.is_err(),
            "outside agent must not answer Bluetooth pairing cards"
        );
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                open.id(),
                "do_not_pair",
                None,
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &ext_caller, pair()),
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
async fn a_guest_callers_pairing_still_waits_for_the_owners_card_and_cannot_answer_codes() {
    crate::test_support::isolated_env_test!();
    a_guests_pairing_waits(KernelConnectionClass::KernelAgent).await;
    a_guests_pairing_waits(KernelConnectionClass::ExternalAgent).await;
}

async fn a_guests_pairing_waits(class: KernelConnectionClass) {
    let f = fixture();
    let state = &f.state;
    let phone = just_works_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let guest = guest_caller(class);

    let answer = async {
        let open = card(state, &owner).await;
        assert_eq!(
            open.message(),
            "An agent asks to pair Keyboard K380 with this machine."
        );
        // Guest cannot answer Bluetooth pairing cards even with a reach-shaped caller id.
        let answer_req = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: ACCESS_INTERACTION_SCOPE.into(),
            interaction_id: open.id().into(),
            choice_id: "pair".into(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        });
        let mut guest_answer =
            KernelCommand::from_local_request("guest-answer", None, None, &answer_req);
        guest_answer.caller.connection_class = Some(class);
        guest_answer.caller.caller_id = "reach:fake-guest-run".into();
        guest_answer.caller.user_id = Some("room-guest-user".into());
        assert!(
            f.router.dispatch(guest_answer, answer_req).await.is_err(),
            "guest caller must not answer Bluetooth pairing cards"
        );
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                open.id(),
                "do_not_pair",
                None,
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &guest, pair()),
        answer
    );

    let refusal = result.unwrap_err();
    assert!(
        matches!(&refusal, crate::error::DaemonError::MachineRequest { code, .. } if code == "bluetooth_pairing_declined"),
        "{refusal:?}"
    );
    assert!(!trusted(&phone));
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

    let crate::local::DeviceResult::Bluetooth { bluetooth } = result.unwrap() else {
        panic!("expected the Bluetooth state");
    };
    assert!(bluetooth
        .devices
        .iter()
        .any(|d| d.address == KEYBOARD && d.paired));
    assert!(trusted(&phone));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwarded_outside_agent_with_terminal_class_waits_for_owners_card_and_pairs_when_allowed()
{
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = just_works_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let mut forwarded_outside = caller(KernelConnectionClass::Terminal);
    forwarded_outside.caller.user_id = Some(owner.clone());
    forwarded_outside.forwarded_for_agent = Some(crate::runtime::command::ForwardedAgent::of(
        &crate::local::test_support::outside_agent_there(None),
    ));

    let answer = async {
        let open = card(state, &owner).await;
        assert_eq!(
            open.message(),
            "An agent asks to pair Keyboard K380 with this machine."
        );
        assert!(
            !phone
                .bluez_log()
                .iter()
                .any(|entry| entry.starts_with("Pair")),
            "BlueZ must not be asked before the owner allows a forwarded outside agent"
        );
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                open.id(),
                "pair",
                None,
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &forwarded_outside, pair()),
        answer
    );
    let crate::local::DeviceResult::Bluetooth { bluetooth } = result.unwrap() else {
        panic!("expected the Bluetooth state");
    };
    assert!(bluetooth
        .devices
        .iter()
        .any(|d| d.address == KEYBOARD && d.paired));
    assert!(trusted(&phone));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwarded_owners_own_agent_pairs_without_card_and_can_answer_device_codes() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let owner = state.owned.config_projection.local_owner_user_id();
    let mut forwarded_own = caller(KernelConnectionClass::Terminal);
    forwarded_own.caller.user_id = Some(owner.clone());
    forwarded_own.forwarded_for_agent = Some(crate::runtime::command::ForwardedAgent::InChariox {
        kernel: "kernel-laptop".into(),
        grant_id: "reach:run-1".into(),
        person_asked: true,
        owners_consent: None,
    });

    // 1. Just Works pairing succeeds with no card.
    let phone = just_works_phone().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        state.device_request_for_caller(&phone.services, &forwarded_own, pair()),
    )
    .await
    .expect("forwarded owner agent pairing must not wait for a card")
    .unwrap();
    assert!(trusted(&phone));
    assert!(state.open_kernel_wide_inbox_interactions(&owner).is_empty());

    // 2. Device PIN card can be answered by the forwarded owner's own agent.
    let phone = entering_phone().await;
    let answer = async {
        let open = card(state, &owner).await;
        assert_eq!(open.message(), "Enter the code Keyboard K380 shows.");
        let answer_req = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: ACCESS_INTERACTION_SCOPE.into(),
            interaction_id: open.id().into(),
            choice_id: "code".into(),
            custom_reply: Some("004321".into()),
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        });
        let mut cmd =
            KernelCommand::from_local_request("forwarded-own-answer", None, None, &answer_req);
        cmd.caller.caller_kind = crate::runtime::command::KernelCallerKind::RemoteClient;
        cmd.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
        cmd.caller.user_id = Some(owner.clone());
        cmd.forwarded_for_agent = Some(crate::runtime::command::ForwardedAgent::InChariox {
            kernel: "kernel-laptop".into(),
            grant_id: "reach:run-1".into(),
            person_asked: true,
            owners_consent: None,
        });
        f.router.dispatch(cmd, answer_req).await.unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &forwarded_own, pair()),
        answer
    );
    let crate::local::DeviceResult::Bluetooth { bluetooth } = result.unwrap() else {
        panic!("expected the Bluetooth state");
    };
    assert!(bluetooth
        .devices
        .iter()
        .any(|d| d.address == KEYBOARD && d.paired));
    assert!(trusted(&phone));
}

/// The owner's agent on another machine whose kernel does not say that the owner asked: a guest
/// wrote in its turn, a timer started it, or that kernel is too old to say. It pairs with no card,
/// and it answers no code by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forwarded_agent_without_the_owners_words_pairs_with_no_card_but_answers_no_code() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let owner = state.owned.config_projection.local_owner_user_id();
    let not_asked = |mut command: KernelCommand| {
        command.caller.user_id = Some(owner.clone());
        command.forwarded_for_agent = Some(crate::runtime::command::ForwardedAgent::InChariox {
            kernel: "kernel-laptop".into(),
            grant_id: "reach:run-1".into(),
            person_asked: false,
            owners_consent: None,
        });
        command
    };
    let forwarded = not_asked(caller(KernelConnectionClass::Terminal));

    let phone = just_works_phone().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        state.device_request_for_caller(&phone.services, &forwarded, pair()),
    )
    .await
    .expect("the owner's agent must not wait for a card")
    .unwrap();
    assert!(trusted(&phone));

    let phone = entering_phone().await;
    let answer = async {
        let open = card(state, &owner).await;
        assert_eq!(open.message(), "Enter the code Keyboard K380 shows.");
        let answer_req = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: ACCESS_INTERACTION_SCOPE.into(),
            interaction_id: open.id().into(),
            choice_id: "code".into(),
            custom_reply: Some("004321".into()),
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        });
        let mut own_answer =
            KernelCommand::from_local_request("forwarded-answer", None, None, &answer_req);
        own_answer.caller.caller_kind = crate::runtime::command::KernelCallerKind::RemoteClient;
        own_answer.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
        assert!(
            f.router
                .dispatch(not_asked(own_answer), answer_req)
                .await
                .is_err(),
            "the agent must not answer the owner's card itself"
        );
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                open.id(),
                "do_not_pair",
                None,
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &forwarded, pair()),
        answer
    );
    // Not an error: the owner's no to the code ends with the devices as they are.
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

/// An outside agent that the owner accepted, by the grant it came in with.
fn accepted_caller(
    f: &super::tests::Fixture,
    request: &LocalDaemonRequest,
) -> (String, KernelCommand) {
    let grant = f.state.insert_access_grant_for_test(&f.request.session_id);
    (grant.clone(), outside_caller(f, &grant, request))
}

fn outside_caller(
    f: &super::tests::Fixture,
    grant: &str,
    request: &LocalDaemonRequest,
) -> KernelCommand {
    let mut caller = KernelCommand::from_local_request("bluetooth-outside", None, None, request);
    caller.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
    caller.caller.caller_id = grant.into();
    caller.caller.user_id = Some(f.state.owned.config_projection.local_owner_user_id());
    caller
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_accepted_outside_agent_pairs_without_a_card_and_answers_the_devices_code() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let owner = state.owned.config_projection.local_owner_user_id();
    let (grant, caller) = accepted_caller(
        &f,
        &LocalDaemonRequest::Device(DeviceRequest { command: pair() }),
    );

    let phone = just_works_phone().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        state.device_request_for_caller(&phone.services, &caller, pair()),
    )
    .await
    .expect("no card waits for the owner")
    .unwrap();
    assert!(trusted(&phone));

    let phone = entering_phone().await;
    let answer = async {
        let open = card(state, &owner).await;
        let request = LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: ACCESS_INTERACTION_SCOPE.into(),
            interaction_id: open.id().into(),
            choice_id: "code".into(),
            custom_reply: Some("004321".into()),
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        });
        let not_accepted = outside_caller(&f, "no-such-grant", &request);
        assert!(f
            .router
            .dispatch(not_accepted, request.clone())
            .await
            .is_err());
        f.router
            .dispatch(outside_caller(&f, &grant, &request), request)
            .await
            .expect("it answers the code of the device it pairs");
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &caller, pair()),
        answer
    );
    result.unwrap();
    assert!(trusted(&phone));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pairing_that_waits_for_an_answer_ends_when_the_owner_takes_the_acceptance_back() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let owner = state.owned.config_projection.local_owner_user_id();
    let (grant, caller) = accepted_caller(
        &f,
        &LocalDaemonRequest::Device(DeviceRequest { command: pair() }),
    );
    let phone = comparing_phone().await;
    let taken_back = async {
        card(state, &owner).await;
        state
            .revoke_kernel_access(Some(&owner), Some(&grant), "test_done")
            .unwrap();
    };
    let (_, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            state.device_request_for_caller(&phone.services, &caller, pair()),
            taken_back
        )
    })
    .await
    .expect("the question ends with the acceptance");
    assert!(!trusted(&phone));
    assert!(state.open_kernel_wide_inbox_interactions(&owner).is_empty());

    // From now on it asks the owner first, like any agent the owner did not accept.
    let phone = just_works_phone().await;
    let answer = async {
        let open = card(state, &owner).await;
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                open.id(),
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
    result.unwrap_err();
    assert!(!trusted(&phone));
}

/// The same for an outside agent on another machine: that machine tells this one that the acceptance
/// ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pairing_begun_from_another_machine_ends_with_the_acceptance_there() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let owner = state.owned.config_projection.local_owner_user_id();
    let sender = crate::local::test_support::outside_agent_there(Some(true));
    let request = LocalDaemonRequest::Device(DeviceRequest { command: pair() });
    let taken_back = async {
        card(state, &owner).await;
        crate::transport::relay_client::forwarded_answer_to(
            &f.router,
            &owner,
            &sender,
            "taken-back",
            LocalDaemonRequest::RevokeKernelAccessGrant(
                crate::local::RevokeKernelAccessGrantRequest {
                    grant_id: Some(sender.grant_id.clone()),
                },
            ),
        )
        .await
        .unwrap();
    };
    let phone = comparing_phone().await;
    // What the forwarded request leaves here (`keep_remote_requester`).
    state
        .owned
        .kernel_access
        .lock()
        .unwrap()
        .remote_requesters
        .insert(
            "laptop:grant-there".into(),
            crate::runtime::kernel_access::RemoteRequester {
                origin_name: "laptop".into(),
                harness: sender.harness.clone(),
                lease_until: std::time::Instant::now() + std::time::Duration::from_secs(45),
                accepted: true,
                silent: false,
            },
        );
    let mut caller = KernelCommand::from_local_request("from-the-laptop", None, None, &request);
    caller.caller.connection_class = Some(KernelConnectionClass::Terminal);
    caller.caller.user_id = Some(owner.clone());
    caller.forwarded_for_agent = Some(crate::runtime::command::ForwardedAgent::of(&sender));
    let (_, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            state.device_request_for_caller(&phone.services, &caller, pair()),
            taken_back
        )
    })
    .await
    .expect("the question ends with the acceptance");
    assert!(!trusted(&phone));
    assert!(state.open_kernel_wide_inbox_interactions(&owner).is_empty());
}
