//! The owner answers one redacted prompt. Later joins use only its handle.
use super::tests::fixture;
use super::vault_tests::unlock;
use crate::config::VaultUseTarget;
use crate::local::{
    DeviceCommand, DeviceRequest, KernelConnectionClass, LocalDaemonRequest, WifiCommand,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wifi_vault_join_prompts_the_owner_and_limits_the_handle_to_the_scanned_name() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let state = &f.state;
    let phone = crate::device::network_tests::wifi_phone().await;
    let owner = state.owned.config_projection.local_owner_user_id();
    let join = |ssid: &str, password_ref| {
        DeviceCommand::Wifi(WifiCommand::Connect {
            ssid: ssid.into(),
            password_ref,
            selection_id: None,
            request_password: false,
        })
    };
    let connect = join("neighbour", None);
    let request = LocalDaemonRequest::Device(DeviceRequest {
        command: connect.clone(),
    });
    let mut caller = KernelCommand::from_local_request("wifi-owner", None, None, &request);
    caller.caller.connection_class = Some(KernelConnectionClass::Terminal);
    let log = crate::logging::capture::start();
    let secret = "synthetic-network-key";
    let answer = async {
        let prompt = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(prompt) = state
                    .passkey_prompts_for(&owner)
                    .into_iter()
                    .find(|p| p.title == "Join Neighbour?")
                {
                    break prompt;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Wi-Fi password prompt");
        assert_eq!(prompt.kind, crate::local::PasskeyPromptKind::VaultSecret);
        for (key, text) in [
            ("wifi_title", &prompt.title),
            ("wifi_message", &prompt.message),
        ] {
            let template = crate::session::runtime_card_copy("vault_secret_request", key).unwrap();
            assert!(template.contains("{ssid}"));
            assert_eq!(text, &template.replace("{ssid}", "Neighbour"));
        }
        assert!(state.passkey_prompts_for("another-owner").is_empty());
        state
            .resolve_terminal_runtime_interaction(
                ACCESS_INTERACTION_SCOPE,
                &prompt.interaction_id,
                "secret",
                Some(secret),
                Some(&owner),
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&phone.services, &caller, connect),
        answer
    );
    assert!(!serde_json::to_string(&result.unwrap())
        .unwrap()
        .contains(secret));
    assert!(phone.received_password(secret));
    let entry = crate::credential::load_user_credentials()
        .unwrap()
        .into_iter()
        .find(|c| c.description.as_deref() == Some("Wi-Fi Neighbour"))
        .unwrap();
    assert_eq!(
        entry.metadata.unwrap().use_binding.unwrap().target,
        VaultUseTarget::Wifi {
            ssid: "Neighbour".into()
        }
    );
    caller.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    let second = crate::device::network_tests::wifi_phone().await;
    assert!(state
        .device_request_for_caller(
            &second.services,
            &caller,
            join("Mixed", Some(entry.id.clone()))
        )
        .await
        .is_err());
    assert!(!second.received_password(secret));
    state
        .device_request_for_caller(&second.services, &caller, join("NEIGHBOUR", Some(entry.id)))
        .await
        .unwrap();
    assert!(second.received_password(secret));
    let automatic = crate::device::network_tests::wifi_phone().await;
    state
        .device_request_for_caller(&automatic.services, &caller, join("Neighbour", None))
        .await
        .unwrap();
    assert!(automatic.received_password(secret));
    caller.caller.user_id = Some("unrelated-user".into());
    let guest = crate::device::network_tests::wifi_phone().await;
    let err = state
        .device_request_for_caller(&guest.services, &caller, join("Neighbour", None))
        .await
        .unwrap_err();
    assert!(
        matches!(err, crate::error::DaemonError::MachineRequest {code,..} if code == "device_permission_denied")
    );
    assert!(!guest.received_password(secret));
    assert!(!log.records().iter().any(|line| line.contains(secret)));
    assert!(
        !serde_json::to_string(&state.owned.session_snapshot(f.run.session_id()).unwrap())
            .unwrap()
            .contains(secret)
    );
    state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn wifi_discovery_and_dispatch_use_the_ordinary_owner_request() {
    use crate::transport::runtime_tools::wifi::NAME;
    let f = fixture();
    let token = "sudo-fixture-bearer";
    assert!(!include_str!("../../../../agent_upfront_tools.json").contains(NAME));
    assert!(f
        .router
        .runtime_tool_specs_for_auth_token(token)
        .iter()
        .any(|s| s.name == NAME));
    assert!(!f
        .router
        .runtime_tool_specs_for_auth_token("unknown-token")
        .iter()
        .any(|s| s.name == NAME));
    let status = serde_json::json!({"action":"status"});
    let ordinary = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            token,
            "chariox_kernel_request",
            serde_json::json!({"request":{"Device":{"command":{"op":"wifi","action":"status"}}}}),
        )
        .await;
    for name in [
        NAME,
        "chariox_device_wifi",
        "mcp__chariox__chariox_device_wifi",
    ] {
        let wifi = f
            .router
            .dispatch_authenticated_runtime_tool_call(token, name, status.clone())
            .await;
        match (&ordinary, wifi) {
            (Ok(expected), Ok(actual)) => assert_eq!(expected.payload, actual.payload),
            (Err(expected), Err(actual)) => {
                assert_eq!(expected.to_string(), actual.to_string());
                assert!(matches!(
                    actual,
                    crate::error::DaemonError::MachineRequest { .. }
                ));
            }
            _ => panic!("Wi-Fi and Device requests must reach the same service"),
        }
    }
    assert!(f.state.list_sudo_turns("local").is_empty());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wifi_agent_join_requires_the_owner_and_never_tries_an_ambiguous_entry() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let state = &f.state;
    let phone = crate::device::network_tests::wifi_phone().await;
    let owner = state.kernel_owner_user_id();
    let join = DeviceCommand::Wifi(WifiCommand::Connect {
        ssid: "Neighbour".into(),
        password_ref: None,
        selection_id: None,
        request_password: false,
    });
    let request = LocalDaemonRequest::Device(DeviceRequest {
        command: join.clone(),
    });
    let mut caller = KernelCommand::from_local_request("wifi-agent", None, None, &request);
    caller.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    let attempt = || state.device_request_for_caller(&phone.services, &caller, join.clone());
    let refused = |error, expected: &str| {
        assert!(matches!(error,
            crate::error::DaemonError::MachineRequest {code,..} if code==expected
        ))
    };
    refused(attempt().await.unwrap_err(), "wifi_vault_locked");
    assert!(state.passkey_prompts_for(&owner).is_empty());
    unlock(&f);
    let answer = |choice: &'static str, text: &'static str| {
        let user = &owner;
        async move {
            let prompt = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Some(p) = state
                        .passkey_prompts_for(user)
                        .into_iter()
                        .find(|p| p.kind == crate::local::PasskeyPromptKind::VaultSecret)
                    {
                        break p;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let reply = (choice == "secret").then_some(text);
            state
                .resolve_terminal_runtime_interaction(
                    ACCESS_INTERACTION_SCOPE,
                    &prompt.interaction_id,
                    choice,
                    reply,
                    Some(user),
                )
                .await
                .unwrap();
            assert!(state
                .resolve_terminal_runtime_interaction(
                    ACCESS_INTERACTION_SCOPE,
                    &prompt.interaction_id,
                    choice,
                    reply,
                    Some(user)
                )
                .await
                .is_err());
        }
    };
    let (cancelled, ()) = tokio::join!(attempt(), answer("cancel", ""));
    refused(cancelled.unwrap_err(), "wifi_password_required");
    assert!(!phone.received_password("synthetic-network-key"));
    let (joined, ()) = tokio::join!(attempt(), answer("secret", "synthetic-network-key"));
    joined.unwrap();
    assert!(phone.received_password("synthetic-network-key"));
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let previous = crate::credential::load_user_credentials()
        .unwrap()
        .into_iter()
        .find(|c| c.description.as_deref() == Some("Wi-Fi Neighbour"))
        .unwrap();
    let correct = DeviceCommand::Wifi(WifiCommand::Connect {
        ssid: "Neighbour".into(),
        password_ref: None,
        selection_id: None,
        request_password: true,
    });
    let stale = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while state.passkey_prompts_for(&owner).is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut moved = previous.clone();
        moved
            .metadata
            .as_mut()
            .unwrap()
            .use_binding
            .as_mut()
            .unwrap()
            .target = VaultUseTarget::Wifi {
            ssid: "Different".into(),
        };
        registry.rebind(moved).unwrap();
        answer("secret", "late-correction").await;
    };
    let other = crate::device::network_tests::wifi_phone().await;
    let (result, ()) = tokio::join!(
        state.device_request_for_caller(&other.services, &caller, correct),
        stale
    );
    refused(result.unwrap_err(), "wifi_password_required");
    assert!(!other.received_password("synthetic-network-key"));
    let selected_id = previous.id.clone();
    registry.rebind(previous).unwrap();
    let checked = crate::device::network_tests::wifi_phone().await;
    state
        .device_request_for_caller(&checked.services, &caller, join.clone())
        .await
        .unwrap();
    assert!(checked.received_password("synthetic-network-key"));
    assert!(!checked.received_password("late-correction"));
    let credential = super::super::owner_vault::owner_credential(
        owner.clone(),
        "Other entry".into(),
        "Password",
        crate::config::VaultUseBinding {
            target: VaultUseTarget::Wifi {
                ssid: "Neighbour".into(),
            },
            value_kind: Default::default(),
            extra_targets: Vec::new(),
        },
    )
    .unwrap();
    crate::credential::CharioxCredentialRegistry::user()
        .unwrap()
        .upsert(credential)
        .unwrap();
    let other = crate::device::network_tests::wifi_phone().await;
    refused(
        state
            .device_request_for_caller(&other.services, &caller, join)
            .await
            .unwrap_err(),
        "wifi_password_ambiguous",
    );
    assert!(!other.received_password("synthetic-network-key"));
    assert!(state.passkey_prompts_for(&owner).is_empty());

    let update = |ssid: &str, id: &str| {
        DeviceCommand::Wifi(WifiCommand::Connect {
            ssid: ssid.into(),
            selection_id: Some(uuid::Uuid::new_v4()),
            password_ref: Some(id.into()),
            request_password: true,
        })
    };
    for invalid in [
        update("Mixed", &selected_id),
        update("Neighbour", "missing"),
    ] {
        refused(
            state
                .device_request_for_caller(&other.services, &caller, invalid)
                .await
                .unwrap_err(),
            "wifi_password_required",
        );
        assert!(state.passkey_prompts_for(&owner).is_empty());
    }
    let count = crate::credential::load_user_credentials().unwrap().len();
    let retry = || {
        state.device_request_for_caller(&other.services, &caller, update("Neighbour", &selected_id))
    };
    let (cancelled, ()) = tokio::join!(retry(), answer("cancel", ""));
    refused(cancelled.unwrap_err(), "wifi_password_required");
    assert!(!other.received_password("synthetic-network-key"));
    let (corrected, ()) = tokio::join!(retry(), answer("secret", "updated-network-key"));
    corrected.unwrap();
    assert!(other.received_password("updated-network-key"));
    assert_eq!(
        crate::credential::load_user_credentials().unwrap().len(),
        count
    );
    state.shutdown_cleanup().await.unwrap();
}
