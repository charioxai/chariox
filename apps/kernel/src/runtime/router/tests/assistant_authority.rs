// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1628 (tracker #388): an Assistant acts for the person.
//!
//! Only payments, accepting an external agent, and unlocking the Vault stay with the person:
//! - Approving Cloud device sign-in (`ApproveCloudRelayLogin` and `chariox.kernels.enroll`) works
//!   for an Assistant without a browser page or owner card, recording the Assistant as its origin.
//! - Generating a password in the Vault and using it for one stated purpose works for an Assistant
//!   without leaking the value into tool results, logs, or history.
//! - Pairing (`CreatePairingInvite`, `CreateTerminalPairingLink`, `RecordPairedClient`,
//!   `JoinKernelLink`) works for an Assistant, recording the Assistant as its origin so the person
//!   can see it and revoke it, while ordinary Room agents stay refused.
//! - Payments, accepting an external agent, and unlocking/revealing the Vault stay refused.
use super::*;
use crate::local::{AssistantsResult, VaultUnlockDuration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PASSKEY: &str = "assistant-authority-passkey";

async fn owner(
    router: &CommandRouter,
    value: serde_json::Value,
) -> Result<LocalDaemonResponse, DaemonError> {
    let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
    let mut command = KernelCommand::from_local_request(
        format!("assistant-auth-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "assistant-auth")
        .await;
    router.dispatch(command, request).await
}

async fn ensure_assistant_and_sitter(
    home: &crate::test_support::TestWorktree,
    app: &Arc<Mutex<DaemonApp>>,
    router: &CommandRouter,
) -> (crate::local::AssistantView, String, String) {
    let LocalDaemonResponse::Assistants {
        result: AssistantsResult::Ensured { assistant, .. },
    } = owner(
        router,
        serde_json::json!({
            "Assistants": {
                "action": "ensure_default",
                "provider": "dev-stub",
                "model": "model",
            }
        }),
    )
    .await
    .unwrap()
    else {
        panic!("expected ensured default assistant")
    };
    let (assistant_token, sitter_token) = {
        let mut app = app.lock().await;
        let folder = home.path().join("sitter");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        let (room, sitter) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(folder.clone(), folder))
            .unwrap();
        let assistant_token = launch_test_provider(
            &mut app,
            &assistant.thread.session_id,
            &assistant.thread.agent_id,
            "dev-stub",
            "dev-stub",
            "model",
        )
        .runtime_mcp_auth_token()
        .unwrap()
        .to_string();
        let sitter_token = launch_test_provider(
            &mut app,
            room.id(),
            sitter.id(),
            "dev-stub",
            "dev-stub",
            "model",
        )
        .runtime_mcp_auth_token()
        .unwrap()
        .to_string();
        (assistant_token, sitter_token)
    };
    (assistant, assistant_token, sitter_token)
}

async fn kernel_request(
    router: &CommandRouter,
    token: &str,
    request: serde_json::Value,
) -> Result<serde_json::Value, String> {
    router
        .dispatch_authenticated_runtime_tool_call(
            token,
            "chariox_kernel_request",
            serde_json::json!({ "request": request }),
        )
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| {
            if result.ok {
                Ok(result.payload)
            } else {
                Err(result.payload.to_string())
            }
        })
}

async fn start_standin_cloud() -> (String, Arc<std::sync::Mutex<Vec<(String, String)>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let states = Arc::new(std::sync::Mutex::new(std::collections::HashMap::from([
        (
            "ABCD-EFGH".to_string(),
            ("PENDING".to_string(), "Drill box".to_string()),
        ),
        (
            "WXYZ-1234".to_string(),
            ("PENDING".to_string(), "Second box".to_string()),
        ),
    ])));
    let decisions = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let (states_clone, decisions_clone) = (Arc::clone(&states), Arc::clone(&decisions));
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut bytes = Vec::new();
            let header_end = loop {
                let mut chunk = [0u8; 4096];
                let Ok(n) = socket.read(&mut chunk).await else {
                    break 0;
                };
                if n == 0 {
                    break 0;
                }
                bytes.extend_from_slice(&chunk[..n]);
                if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            if header_end == 0 {
                continue;
            }
            let head = String::from_utf8_lossy(&bytes[..header_end]).to_string();
            let length: usize = head
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            while bytes.len() < header_end + length {
                let mut chunk = [0u8; 4096];
                let Ok(n) = socket.read(&mut chunk).await else {
                    break;
                };
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..n]);
            }
            let credential_ok = head
                .to_ascii_lowercase()
                .contains("x-chariox-kernel-credential: synthetic-test-credential");
            let first = head.lines().next().unwrap_or_default().to_owned();
            let (code, body) = if !credential_ok {
                (
                    "403 Forbidden",
                    serde_json::json!({"error":{"code":"session_invalid","message":"no"}}),
                )
            } else if let Some(rest) =
                first.strip_prefix("GET /v1/kernel-device-approvals?userCode=")
            {
                let user_code = rest.split_whitespace().next().unwrap_or_default();
                let expires_at = (chrono::Utc::now() + chrono::Duration::seconds(600)).to_rfc3339();
                let guard = states_clone.lock().unwrap();
                if let Some((status, machine_name)) = guard.get(user_code) {
                    (
                        "200 OK",
                        serde_json::json!({
                            "userCode": user_code,
                            "status": status,
                            "machineName": machine_name,
                            "expiresAt": expires_at,
                        }),
                    )
                } else {
                    (
                        "404 Not Found",
                        serde_json::json!({"error":{"code":"not_found","message":"not found"}}),
                    )
                }
            } else if first.starts_with("POST /v1/kernel-device-approvals") {
                let req: serde_json::Value =
                    serde_json::from_slice(&bytes[header_end..]).unwrap_or_default();
                let user_code = req["userCode"].as_str().unwrap_or_default().to_string();
                let decision = req["decision"].as_str().unwrap_or_default().to_string();
                decisions_clone
                    .lock()
                    .unwrap()
                    .push((user_code.clone(), decision.clone()));
                if let Some((status, _)) = states_clone.lock().unwrap().get_mut(&user_code) {
                    *status = if decision == "approve" {
                        "APPROVED".into()
                    } else {
                        "DENIED".into()
                    };
                }
                ("200 OK", serde_json::json!({"decision": decision}))
            } else {
                (
                    "404 Not Found",
                    serde_json::json!({"error":{"code":"not_found","message":"not found"}}),
                )
            };
            let body = body.to_string();
            let _ = socket
                .write_all(
                    format!(
                        "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
        }
    });
    (api_url, decisions)
}

#[test]
fn assistant_approves_cloud_device_signin_without_browser_and_person_sees_and_revokes_it() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let (api_url, decisions) = start_standin_cloud().await;
                    let home = crate::test_support::TestWorktree::new("assistant_cloud_signin");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    config.relay_url = Some("wss://relay.example.test".into());
                    config.relay_token = Some("test-relay-token".into());
                    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
                        api_url,
                        email: "owner@example.test".into(),
                        account_id: "acct-1".into(),
                        user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                        account_slug: "owner".into(),
                        realm_id: "realm-1".into(),
                        relay_url: "wss://relay.example.test".into(),
                        issuer_id: "issuer-1".into(),
                        kernel_credential: Some("synthetic-test-credential".into()),
                        ..Default::default()
                    });
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (assistant, assistant_token, sitter_token) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    // An ordinary Room agent is still refused direct Cloud sign-in approval.
                    let sitter_refused = kernel_request(
                        &router,
                        &sitter_token,
                        serde_json::json!({
                            "ApproveCloudRelayLogin": { "user_code": "abcd efgh" }
                        }),
                    )
                    .await
                    .unwrap_err();
                    assert!(!sitter_refused.is_empty());

                    // 1. Assistant approves sign-in directly via request, with no browser page.
                    let approved = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "ApproveCloudRelayLogin": { "user_code": "abcd efgh" }
                        }),
                    )
                    .await
                    .expect("Assistant must approve waiting device sign-in without a browser page");
                    assert_eq!(
                        approved["CloudRelayLoginApproved"]["user_code"],
                        "ABCD-EFGH"
                    );
                    assert_eq!(
                        approved["CloudRelayLoginApproved"]["machine_name"],
                        "Drill box"
                    );
                    let origin = approved["CloudRelayLoginApproved"]["approved_by"]
                        .as_str()
                        .expect("approval must name the Assistant origin");
                    assert!(
                        origin.contains(&assistant.name)
                            && origin.contains(&assistant.assistant_id),
                        "expected Assistant origin, got: {origin}"
                    );

                    // 2. Assistant calls chariox.kernels.enroll directly: approves without raising an owner card.
                    let enrolled = router
                        .dispatch_authenticated_runtime_tool_call(
                            &assistant_token,
                            "chariox.kernels.enroll",
                            serde_json::json!({ "user_code": "wxyz 1234" }),
                        )
                        .await
                        .expect("Assistant chariox.kernels.enroll should approve directly");
                    assert!(enrolled.ok);
                    assert_eq!(enrolled.payload["status"], "approved");
                    assert_eq!(enrolled.payload["kernel"], "Second box");
                    let enroll_origin = enrolled.payload["approved_by"]
                        .as_str()
                        .expect("enroll response must name the Assistant origin");
                    assert!(
                        enroll_origin.contains(&assistant.assistant_id),
                        "expected Assistant origin on enroll, got: {enroll_origin}"
                    );
                    let active_cards = router
                        .runtime_state()
                        .session_snapshot(&assistant.thread.session_id)
                        .await
                        .unwrap()
                        .active_interactions()
                        .len();
                    assert_eq!(
                        active_cards, 0,
                        "Assistant enrollment must not raise an owner card"
                    );

                    // 3. Person sees both approvals with Assistant origin and can revoke the machine.
                    let listed = owner(
                        &router,
                        serde_json::json!({ "ListCloudRelayLoginApprovals": {} }),
                    )
                    .await
                    .expect("person lists Cloud device sign-in approvals");
                    let listed_json = serde_json::to_value(&listed).unwrap();
                    let approvals = listed_json["CloudRelayLoginApprovalsListed"]["approvals"]
                        .as_array()
                        .expect("approvals array");
                    assert!(
                        approvals.iter().any(|item| {
                            item["user_code"] == "ABCD-EFGH"
                                && item["approved_by"]
                                    .as_str()
                                    .is_some_and(|by| by.contains(&assistant.assistant_id))
                        }),
                        "person must see ABCD-EFGH approval with Assistant origin: {approvals:?}"
                    );
                    assert!(
                        approvals.iter().any(|item| {
                            item["user_code"] == "WXYZ-1234"
                                && item["approved_by"]
                                    .as_str()
                                    .is_some_and(|by| by.contains(&assistant.assistant_id))
                        }),
                        "person must see WXYZ-1234 approval with Assistant origin: {approvals:?}"
                    );
                    assert_eq!(
                        *decisions.lock().unwrap(),
                        vec![
                            ("ABCD-EFGH".to_string(), "approve".to_string()),
                            ("WXYZ-1234".to_string(), "approve".to_string()),
                        ]
                    );

                    // Person can take the enrolled machine back via ForgetRemoteMachine.
                    DaemonConfig::approve_remote_machine("machine-drill-box").unwrap();
                    let forgotten = owner(
                        &router,
                        serde_json::json!({
                            "ForgetRemoteMachine": { "machine_ref": "machine-drill-box" }
                        }),
                    )
                    .await
                    .expect("person revokes approved machine");
                    assert!(matches!(
                        forgotten,
                        LocalDaemonResponse::RemoteMachineForgotten { .. }
                    ));
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_generates_and_uses_vault_password_without_leaking_value_and_person_can_remove_it() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_vault_pw");
                    let vault = home.path().join(".vault").join("assistant-vault.json");
                    crate::secret::create_chariox_encrypted_vault_for_test(&vault, PASSKEY)
                        .unwrap();
                    crate::secret::unlock_chariox_encrypted_vault(
                        &vault,
                        PASSKEY,
                        crate::secret::VaultUnlockLease::KernelShutdown,
                    )
                    .unwrap();
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    config.user_config.credential_vault.backend =
                        crate::config::CredentialVaultBackend::CharioxEncrypted;
                    config.user_config.credential_vault.path = vault.display().to_string();
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (assistant, assistant_token, _) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    let generated = router
                        .dispatch_authenticated_runtime_tool_call(
                            &assistant_token,
                            "chariox.vault.generate",
                            serde_json::json!({
                                "request_id": "assistant-service-pw",
                                "description": "Service password generated by Assistant",
                                "use_binding": {
                                    "target": {
                                        "kind": "command_environment",
                                        "name": "SERVICE_PASS",
                                        "origin": "https://service.example"
                                    }
                                }
                            }),
                        )
                        .await
                        .expect("Assistant generates a password in the Vault");
                    assert!(generated.ok);
                    let handle = generated.payload["credential_id"]
                        .as_str()
                        .expect("credential_id handle")
                        .to_string();

                    let LocalDaemonResponse::OwnerVault {
                        result: crate::local::OwnerVaultResult::Revealed { value, .. },
                    } = owner(
                        &router,
                        serde_json::json!({ "OwnerVault": { "action": "reveal", "id": handle } }),
                    )
                    .await
                    .expect("owner reveals generated password to verify zero-leak")
                    else {
                        panic!("expected OwnerVaultResult::Revealed")
                    };
                    let raw_secret = zeroize::Zeroizing::new(value.expose_secret().to_string());
                    assert!(raw_secret.len() >= 16);
                    assert!(
                        !generated.payload.to_string().contains(raw_secret.as_str()),
                        "Vault value must never appear in generate result"
                    );

                    // Assistant uses the password for its one stated purpose; output is masked.
                    let used = router
                        .dispatch_authenticated_runtime_tool_call(
                            &assistant_token,
                            "chariox.vault.use_env",
                            serde_json::json!({
                                "origin": "https://service.example",
                                "argv": [
                                    "/bin/sh",
                                    "-c",
                                    "printf 'len=%s val=%s\\n' \"${#SERVICE_PASS}\" \"$SERVICE_PASS\""
                                ],
                                "env": { "SERVICE_PASS": handle }
                            }),
                        )
                        .await
                        .expect("Assistant uses generated password for its stated purpose");
                    assert!(used.ok);
                    assert_eq!(used.payload["status"], "exited");
                    assert_eq!(used.payload["exit_code"], 0);
                    let stdout = used.payload["stdout"].as_str().unwrap_or_default();
                    assert!(
                        stdout.contains(&format!("len={}", raw_secret.len())),
                        "injected password length must match real secret: {stdout}"
                    );
                    assert!(
                        stdout.contains(&format!("val=[vault:{handle}]")),
                        "returned output must mask injected secret: {stdout}"
                    );
                    assert!(
                        !used.payload.to_string().contains(raw_secret.as_str()),
                        "Vault value must never reach the model"
                    );

                    // Check history/events do not leak the generated password.
                    let events = router
                        .runtime_state()
                        .durable_state_store()
                        .load_subject_events_by_kind_after(&handle, "vault.credential_used", 0, 10)
                        .unwrap_or_default();
                    for event in &events {
                        assert!(
                            !event.payload.to_string().contains(raw_secret.as_str()),
                            "Vault value must never appear in durable events"
                        );
                    }

                    // Person sees the Assistant-created entry in ListCredentials and deletes it.
                    let LocalDaemonResponse::CredentialsListed { credentials } = owner(
                        &router,
                        serde_json::json!({ "ListCredentials": null }),
                    )
                    .await
                    .unwrap() else {
                        panic!("expected CredentialsListed")
                    };
                    let entry = credentials
                        .iter()
                        .find(|c| c.id == handle)
                        .expect("person sees Assistant-created Vault entry");
                    assert_eq!(
                        entry.metadata.as_ref().and_then(|m| m.created_by_id.as_deref()),
                        Some(assistant.thread.agent_id.as_str())
                    );
                    owner(
                        &router,
                        serde_json::json!({
                            "OwnerVault": { "action": "delete", "id": handle }
                        }),
                    )
                    .await
                    .expect("person removes Assistant-created Vault entry");
                    let LocalDaemonResponse::CredentialsListed { credentials } = owner(
                        &router,
                        serde_json::json!({ "ListCredentials": null }),
                    )
                    .await
                    .unwrap() else {
                        panic!("expected CredentialsListed")
                    };
                    assert!(
                        credentials.iter().all(|c| c.id != handle),
                        "deleted Vault entry must be gone"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_pairs_devices_with_origin_and_person_sees_and_revokes_it() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_pairing");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    config.relay_url = Some("wss://relay.example.test".into());
                    config.relay_token = Some("shared-test-token".into());
                    config.cloud_relay = None;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (assistant, assistant_token, sitter_token) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    // Ordinary Room agent stays refused pairing.
                    for req in [
                        serde_json::json!({ "CreatePairingInvite": { "intent": "client" } }),
                        serde_json::json!({ "CreateTerminalPairingLink": { "terminal_type": "cli" } }),
                        serde_json::json!({
                            "RecordPairedClient": {
                                "client_id": "sitter-client",
                                "public_key_thumbprint": "a".repeat(64)
                            }
                        }),
                        serde_json::json!({ "JoinKernelLink": { "link": "not-a-valid-link" } }),
                    ] {
                        assert!(
                            kernel_request(&router, &sitter_token, req.clone())
                                .await
                                .is_err(),
                            "ordinary Room agent must stay refused {req}"
                        );
                    }

                    // Assistant can create pairing invites and terminal pairing links.
                    let invite = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({ "CreatePairingInvite": { "intent": "client" } }),
                    )
                    .await
                    .expect("Assistant creates pairing invite");
                    assert!(invite.get("PairingInviteCreated").is_some(), "{invite}");

                    let link = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "CreateTerminalPairingLink": {
                                "terminal_type": "cli",
                                "alias": "Assistant Tablet"
                            }
                        }),
                    )
                    .await
                    .expect("Assistant creates terminal pairing link");
                    let link_terminal_id = link["TerminalPairingLinkCreated"]["pairing"]["terminal_id"]
                        .as_str()
                        .expect("terminal_id")
                        .to_string();

                    // Assistant can record a paired client; origin names the Assistant.
                    let recorded = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "RecordPairedClient": {
                                "client_id": "assistant-paired-cli",
                                "public_key_thumbprint": "b".repeat(64),
                                "alias": "Phone CLI",
                                "terminal_type": "cli"
                            }
                        }),
                    )
                    .await
                    .expect("Assistant records paired client");
                    let recorded_by = recorded["PairedClientRecorded"]["client"]["approved_by"]
                        .as_str()
                        .expect("recorded client must carry Assistant origin");
                    assert!(
                        recorded_by.contains(&assistant.name)
                            && recorded_by.contains(&assistant.assistant_id),
                        "expected Assistant origin, got: {recorded_by}"
                    );

                    // Person sees Assistant origin in ListTerminals (for the link) and ListPairedClients.
                    let terminals = serde_json::to_value(
                        owner(&router, serde_json::json!({ "ListTerminals": null }))
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    let link_entry = terminals["TerminalsListed"]["terminals"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|t| t["terminal_id"] == link_terminal_id)
                        .expect("person sees Assistant-created terminal pairing link");
                    assert!(
                        link_entry["approved_by"]
                            .as_str()
                            .is_some_and(|by| by.contains(&assistant.assistant_id)),
                        "terminal link must carry Assistant origin: {link_entry}"
                    );

                    let paired_clients = serde_json::to_value(
                        owner(&router, serde_json::json!({ "ListPairedClients": null }))
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    let listed_link = paired_clients["PairedClientsListed"]["clients"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|c| c["client_id"] == link_terminal_id)
                        .expect("person sees Assistant-created terminal link in ListPairedClients");
                    assert!(
                        listed_link["approved_by"]
                            .as_str()
                            .is_some_and(|by| by.contains(&assistant.assistant_id)),
                        "paired client list must carry Assistant origin: {listed_link}"
                    );
                    assert!(
                        DaemonConfig::client_pairing_entries().iter().any(|entry| {
                            entry.client_id == "assistant-paired-cli"
                                && entry
                                    .approved_by
                                    .as_deref()
                                    .is_some_and(|by| by.contains(&assistant.assistant_id))
                        }),
                        "recorded paired client must persist Assistant origin"
                    );

                    // Person can revoke both pairings cleanly.
                    let revoked_recorded =
                        DaemonConfig::revoke_paired_client("assistant-paired-cli")
                            .expect("person revokes recorded paired client");
                    assert!(revoked_recorded.revoked);
                    let revoked_link = owner(
                        &router,
                        serde_json::json!({
                            "RevokePairedClient": { "client_id": link_terminal_id }
                        }),
                    )
                    .await
                    .expect("person revokes terminal pairing link");
                    assert!(matches!(
                        revoked_link,
                        LocalDaemonResponse::PairedClientRevoked { client } if client.revoked
                    ));

                    // Assistant is admitted through authorization for JoinKernelLink (fails only on invalid link).
                    let join_err = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({ "JoinKernelLink": { "link": "not-a-valid-link" } }),
                    )
                    .await
                    .unwrap_err();
                    assert!(
                        !join_err.contains("Only the person")
                            && !join_err.contains("at a Chariox terminal"),
                        "Assistant JoinKernelLink must pass authorization, got: {join_err}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_pairing_link_preserves_origin_when_ordinary_terminal_redeems_it() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_pairing_redeem");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    config.relay_url = Some("wss://relay.example.test".into());
                    config.relay_token = Some("shared-test-token".into());
                    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
                        api_url: "https://cloud.example.test".into(),
                        email: "owner@example.test".into(),
                        account_id: "acct-1".into(),
                        user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                        account_slug: "owner".into(),
                        realm_id: "realm-1".into(),
                        relay_url: "wss://relay.example.test".into(),
                        issuer_id: "issuer-1".into(),
                        kernel_credential: None,
                        ..Default::default()
                    });
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (assistant, assistant_token, _) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    // Assistant creates a hosted terminal pairing link.
                    let created = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "CreateTerminalPairingLink": {
                                "terminal_type": "cli",
                                "alias": "Redeemed Laptop"
                            }
                        }),
                    )
                    .await
                    .expect("Assistant creates hosted terminal pairing link");
                    let terminal_id = created["TerminalPairingLinkCreated"]["pairing"]
                        ["terminal_id"]
                        .as_str()
                        .expect("terminal_id")
                        .to_string();
                    let pairing_link = created["TerminalPairingLinkCreated"]["pairing"]
                        ["pairing_link"]
                        .as_str()
                        .expect("pairing_link")
                        .to_string();

                    // An ordinary terminal redeems the link (approved_by = None on the Join request).
                    let joined = serde_json::to_value(
                        owner(
                            &router,
                            serde_json::json!({
                                "JoinTerminalPairingLink": {
                                    "pairing_link": pairing_link,
                                    "alias": "Redeemed Laptop"
                                }
                            }),
                        )
                        .await
                        .expect("ordinary terminal redeems Assistant-created link"),
                    )
                    .unwrap();
                    assert!(
                        joined["TerminalPairingLinkJoined"]["terminal"]["approved_by"]
                            .as_str()
                            .is_some_and(|by| by.contains(&assistant.assistant_id)),
                        "redemption response must preserve Assistant origin: {joined}"
                    );

                    // Both ListTerminals and ListPairedClients still show the Assistant origin after redemption.
                    let terminals = serde_json::to_value(
                        owner(&router, serde_json::json!({ "ListTerminals": null }))
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    let listed_terminal = terminals["TerminalsListed"]["terminals"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|t| t["terminal_id"] == terminal_id)
                        .expect("redeemed terminal must remain listed");
                    assert!(
                        listed_terminal["approved_by"]
                            .as_str()
                            .is_some_and(|by| by.contains(&assistant.assistant_id)),
                        "ListTerminals must preserve Assistant origin after redemption: {listed_terminal}"
                    );

                    let clients = serde_json::to_value(
                        owner(&router, serde_json::json!({ "ListPairedClients": null }))
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    let listed_client = clients["PairedClientsListed"]["clients"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|c| c["client_id"] == terminal_id)
                        .expect("redeemed client must remain listed");
                    assert!(
                        listed_client["approved_by"]
                            .as_str()
                            .is_some_and(|by| by.contains(&assistant.assistant_id)),
                        "ListPairedClients must preserve Assistant origin after redemption: {listed_client}"
                    );

                    let revoked = owner(
                        &router,
                        serde_json::json!({
                            "RevokePairedClient": { "client_id": terminal_id }
                        }),
                    )
                    .await
                    .expect("person revokes redeemed terminal");
                    assert!(matches!(
                        revoked,
                        LocalDaemonResponse::PairedClientRevoked { client } if client.revoked
                    ));
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_is_still_refused_payments() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_refuse_pay");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (assistant, assistant_token, _) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    // Spend/rental budget toggle stays with the person.
                    let config_refused = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "SetUserConfigValue": {
                                "path": "agents.offload_without_asking",
                                "value": "true"
                            }
                        }),
                    )
                    .await
                    .unwrap_err();
                    assert!(
                        config_refused.contains("Only the person"),
                        "expected person-only refusal for spend toggle: {config_refused}"
                    );

                    // Pending card-payment decision stays with the person.
                    let card_id = format!(
                        "{}assistant-pay-1",
                        crate::session::VAULT_PAYMENT_DECISION_PREFIX
                    );
                    let interaction = crate::session::RuntimeInteraction::for_kernel_operation(
                        &card_id,
                        &card_id,
                        "Approve payment",
                        "Approve paying $10.00?",
                        vec![crate::session::RuntimeInteractionChoice::new(
                            "approve", "Approve", "approve", None,
                        )],
                    );
                    let _rx = router
                        .runtime_state()
                        .create_kernel_operation_interaction(
                            crate::runtime::state::InteractionSurface::named(
                                "vault_payment_approval",
                            ),
                            &assistant.thread.session_id,
                            crate::session::DEFAULT_LOCAL_USER_ID,
                            interaction,
                        )
                        .await
                        .unwrap();
                    let card_refused = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "RespondToInteraction": {
                                "session_id": assistant.thread.session_id,
                                "interaction_id": card_id,
                                "choice_id": "approve"
                            }
                        }),
                    )
                    .await
                    .unwrap_err();
                    assert!(
                        card_refused.contains("The person keeps this card"),
                        "expected person-only card refusal for payment: {card_refused}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_is_still_refused_accepting_an_external_agent() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_refuse_ext");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (assistant, assistant_token, _) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    for req in [
                        serde_json::json!({
                            "RequestKernelAccess": {
                                "term": { "minutes": 15 },
                                "reason": "external agent"
                            }
                        }),
                        serde_json::json!({
                            "CoverKernelAccessProcess": { "pid": 2 }
                        }),
                        serde_json::json!({
                            "CoverKernelAccessJob": { "name": "nightly" }
                        }),
                    ] {
                        let refused = kernel_request(&router, &assistant_token, req.clone())
                            .await
                            .unwrap_err();
                        assert!(
                            refused.contains("Only the person"),
                            "refusal for {req} must say who can do it (the person): {refused}"
                        );
                    }

                    // Answering an external-agent access-grant card stays with the person.
                    let card_id = "access-grant:assistant-ext-1";
                    let interaction = crate::session::RuntimeInteraction::for_kernel_operation(
                        card_id,
                        card_id,
                        "Allow external agent",
                        "Allow an external agent to access this machine?",
                        vec![crate::session::RuntimeInteractionChoice::new(
                            "approve", "Approve", "approve", None,
                        )],
                    );
                    let _rx = router
                        .runtime_state()
                        .create_kernel_operation_interaction(
                            crate::runtime::state::InteractionSurface::named("kernel_access_grant"),
                            &assistant.thread.session_id,
                            crate::session::DEFAULT_LOCAL_USER_ID,
                            interaction,
                        )
                        .await
                        .unwrap();
                    let card_refused = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "RespondToInteraction": {
                                "session_id": assistant.thread.session_id,
                                "interaction_id": card_id,
                                "choice_id": "approve"
                            }
                        }),
                    )
                    .await
                    .unwrap_err();
                    assert!(
                        card_refused.contains("The person keeps this card"),
                        "refusal for external-agent card must say the person keeps it: {card_refused}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_is_still_refused_vault_unlock_and_reveal() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_refuse_vault");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (assistant, assistant_token, _) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    for req in [
                        serde_json::json!({
                            "UnlockCredentialVault": {
                                "passphrase": "not-a-real-passphrase",
                                "duration": { "kind": "until_kernel_stops" },
                                "surface": "terminal"
                            }
                        }),
                        serde_json::json!({
                            "OwnerVault": { "action": "reveal", "id": "some-entry" }
                        }),
                        serde_json::json!({
                            "GetCredential": { "id": "some-entry" }
                        }),
                    ] {
                        let refused = kernel_request(&router, &assistant_token, req.clone())
                            .await
                            .unwrap_err();
                        assert!(
                            refused.contains("Only the person"),
                            "refusal for {req} must say only the person can do it: {refused}"
                        );
                    }

                    // Answering a Vault-unlock card stays with the person.
                    let card_id = "vault-unlock-assistant-test-1";
                    let interaction = crate::session::RuntimeInteraction::for_kernel_operation(
                        card_id,
                        card_id,
                        "Unlock Vault",
                        "Enter your Vault passphrase to unlock.",
                        vec![crate::session::RuntimeInteractionChoice::new(
                            "unlock_once",
                            "Unlock once",
                            "unlock_once",
                            None,
                        )
                        .unlocking_vault(VaultUnlockDuration::Once)],
                    );
                    let _rx = router
                        .runtime_state()
                        .create_kernel_operation_interaction(
                            crate::runtime::state::InteractionSurface::named("vault_unlock"),
                            &assistant.thread.session_id,
                            crate::session::DEFAULT_LOCAL_USER_ID,
                            interaction,
                        )
                        .await
                        .unwrap();
                    let card_refused = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "RespondToInteraction": {
                                "session_id": assistant.thread.session_id,
                                "interaction_id": card_id,
                                "choice_id": "unlock_once"
                            }
                        }),
                    )
                    .await
                    .unwrap_err();
                    assert!(
                        card_refused.contains("The person keeps this card"),
                        "refusal for Vault-unlock card must say the person keeps it: {card_refused}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_focuses_and_cycles_agents_while_sitter_guest_and_external_stay_refused() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_focus_parity");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (_assistant, assistant_token, sitter_token) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    let (room_id, agent_a_id, agent_b_id, guest_agent_token) = {
                        let mut app = app.lock().await;
                        let room_id = app
                            .sessions()
                            .list_sessions()
                            .into_iter()
                            .find(|session| session.assistant().is_none())
                            .expect("sitter room")
                            .id()
                            .to_string();
                        let agent_a_id = app
                            .agents()
                            .get_session_agents(&room_id)
                            .into_iter()
                            .next()
                            .expect("first agent")
                            .id()
                            .to_string();
                        let agent_b = spawn_test_agent(&mut app, &room_id, "second", "dev-stub");
                        let agent_b_id = agent_b.id().to_string();
                        let (_, invite) = app
                            .sessions_mut()
                            .create_session_invite(
                                &room_id,
                                "invite-guest-focus".to_string(),
                                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                                None,
                                Some(1),
                                crate::session::CollaborationLevel::Private,
                            )
                            .unwrap();
                        app.sessions_mut()
                            .join_session_invite(
                                &room_id,
                                invite.invite_id(),
                                "guest-user".to_string(),
                                1,
                            )
                            .unwrap();
                        let mut guest_agent_req =
                            crate::agent::CreateAgentRequest::new(room_id.clone(), "dev-stub");
                        guest_agent_req.alias = Some("guest-agent".to_string());
                        guest_agent_req.owner_user_id = "guest-user".to_string();
                        guest_agent_req.works_for_a_guest = true;
                        let guest_agent = app.spawn_agent(guest_agent_req).unwrap();
                        let guest_agent_token = launch_test_provider(
                            &mut app,
                            &room_id,
                            guest_agent.id(),
                            "dev-stub",
                            "dev-stub",
                            "model",
                        )
                        .runtime_mcp_auth_token()
                        .unwrap()
                        .to_string();
                        (room_id, agent_a_id, agent_b_id, guest_agent_token)
                    };

                    // 1. Assistant focuses agent_b and cycles focus in the owner's Room.
                    let focused = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "FocusAgent": {
                                "session_id": room_id,
                                "agent_id": agent_b_id,
                            }
                        }),
                    )
                    .await
                    .expect("Assistant must be able to focus an agent in the owner's Room");
                    assert_eq!(focused["AgentFocused"]["agent"]["id"], agent_b_id);
                    assert_eq!(
                        router
                            .runtime_state()
                            .session_snapshot(&room_id)
                            .await
                            .unwrap()
                            .focused_agent_id(),
                        Some(agent_b_id.as_str())
                    );

                    let cycled = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "CycleAgentFocus": {
                                "session_id": room_id,
                            }
                        }),
                    )
                    .await
                    .expect("Assistant must be able to cycle agent focus in the owner's Room");
                    let cycled_id = cycled["AgentFocusCycled"]["agent"]["id"]
                        .as_str()
                        .expect("cycled agent id")
                        .to_string();
                    assert_ne!(cycled_id, agent_b_id);
                    assert_eq!(
                        router
                            .runtime_state()
                            .session_snapshot(&room_id)
                            .await
                            .unwrap()
                            .focused_agent_id(),
                        Some(cycled_id.as_str())
                    );

                    // 2. Ordinary Room agent stays refused for FocusAgent and CycleAgentFocus.
                    for req in [
                        serde_json::json!({
                            "FocusAgent": { "session_id": room_id, "agent_id": agent_a_id }
                        }),
                        serde_json::json!({
                            "CycleAgentFocus": { "session_id": room_id }
                        }),
                    ] {
                        let refused = kernel_request(&router, &sitter_token, req.clone())
                            .await
                            .unwrap_err();
                        assert!(
                            refused.contains(
                                "owner focus and App acquisition require a terminal decision"
                            ),
                            "ordinary Room agent must stay refused for {req}: {refused}"
                        );
                    }

                    // 3. Guest (invited guest terminal targeting owner's agent, uninvited guest
                    //    terminal, and guest's Room agent) stays refused.
                    let guest_focus_req = LocalDaemonRequest::FocusAgent(FocusAgentRequest {
                        session_id: room_id.clone(),
                        agent_id: agent_b_id.clone(),
                    });
                    let mut guest_cmd =
                        remote_command_for_request(&guest_focus_req, Some("guest-user"));
                    guest_cmd.caller.connection_class =
                        Some(crate::local::KernelConnectionClass::Terminal);
                    assert!(
                        router.dispatch(guest_cmd, guest_focus_req).await.is_err(),
                        "guest terminal must stay refused from focusing the owner's agent"
                    );
                    let stranger_cycle_req =
                        LocalDaemonRequest::CycleAgentFocus(CycleAgentFocusRequest {
                            session_id: room_id.clone(),
                        });
                    let mut stranger_cycle_cmd =
                        remote_command_for_request(&stranger_cycle_req, Some("stranger-user"));
                    stranger_cycle_cmd.caller.connection_class =
                        Some(crate::local::KernelConnectionClass::Terminal);
                    assert!(
                        router
                            .dispatch(stranger_cycle_cmd, stranger_cycle_req)
                            .await
                            .is_err(),
                        "uninvited guest terminal must stay refused from cycling the owner's room focus"
                    );
                    for req in [
                        serde_json::json!({
                            "FocusAgent": { "session_id": room_id, "agent_id": agent_b_id }
                        }),
                        serde_json::json!({
                            "CycleAgentFocus": { "session_id": room_id }
                        }),
                    ] {
                        assert!(
                            kernel_request(&router, &guest_agent_token, req.clone())
                                .await
                                .is_err(),
                            "guest agent must stay refused for {req}"
                        );
                    }

                    // 4. Outside / external agent (even with an approved access grant) stays refused.
                    let external_grant = router
                        .runtime_state()
                        .insert_access_grant_for_test(&room_id);
                    for req in [
                        LocalDaemonRequest::FocusAgent(FocusAgentRequest {
                            session_id: room_id.clone(),
                            agent_id: agent_b_id.clone(),
                        }),
                        LocalDaemonRequest::CycleAgentFocus(CycleAgentFocusRequest {
                            session_id: room_id.clone(),
                        }),
                    ] {
                        let mut ext_cmd =
                            KernelCommand::from_local_request("ext-focus", None, None, &req);
                        ext_cmd.caller.caller_id = external_grant.clone();
                        ext_cmd.caller.connection_class =
                            Some(crate::local::KernelConnectionClass::ExternalAgent);
                        ext_cmd.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
                        let err = router
                            .dispatch(ext_cmd, req)
                            .await
                            .expect_err("external agent must stay refused from changing focus");
                        assert!(
                            err.to_string().contains(
                                "owner focus and App acquisition require a terminal decision"
                            ),
                            "unexpected external-agent refusal: {err}"
                        );
                    }

                    // Focus remains what the Assistant set.
                    assert_eq!(
                        router
                            .runtime_state()
                            .session_snapshot(&room_id)
                            .await
                            .unwrap()
                            .focused_agent_id(),
                        Some(cycled_id.as_str())
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

mod children;
mod parity;

#[test]
fn row_2400_assistant_attach_keeps_full_terminal_while_other_agents_stay_automation_only() {
    std::thread::Builder::new()
        .name("assistant-attach-full-terminal".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant-attach-full");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (_assistant, assistant_token, sitter_token) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    let (room_id, sitter_agent_id) = {
                        let app = app.lock().await;
                        let room_id = app
                            .sessions()
                            .list_sessions()
                            .into_iter()
                            .find(|session| session.assistant().is_none())
                            .expect("sitter room")
                            .id()
                            .to_string();
                        let sitter_agent_id = app
                            .agents()
                            .get_session_agents(&room_id)
                            .into_iter()
                            .next()
                            .expect("sitter agent")
                            .id()
                            .to_string();
                        (room_id, sitter_agent_id)
                    };

                    // 1. Assistant requesting FullTerminal gets FullTerminal (not AutomationOnly).
                    let attached = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "AttachToSession": {
                                "session_id": room_id,
                                "client_id": "assistant-full-terminal",
                                "capability_level": "FullTerminal",
                            }
                        }),
                    )
                    .await
                    .expect("Assistant must attach to the owner's Room");
                    assert_eq!(
                        attached["SessionAttached"]["attachment"]["capability_level"],
                        "FullTerminal",
                        "Row 2400: Assistant AttachToSession(FullTerminal) must stay FullTerminal"
                    );
                    let assistant_attachment_id = attached["SessionAttached"]["attachment"]["id"]
                        .as_str()
                        .expect("assistant attachment id")
                        .to_string();

                    // InteractiveStructured is preserved for an Assistant as well.
                    let structured = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "AttachToSession": {
                                "session_id": room_id,
                                "client_id": "assistant-structured",
                                "capability_level": "InteractiveStructured",
                            }
                        }),
                    )
                    .await
                    .expect("Assistant must attach with InteractiveStructured");
                    assert_eq!(
                        structured["SessionAttached"]["attachment"]["capability_level"],
                        "InteractiveStructured",
                        "Assistant AttachToSession(InteractiveStructured) must stay InteractiveStructured"
                    );

                    // 2. Assistant can use its FullTerminal attachment for terminal-capability
                    //    operations (ReadDirectoryTree) and SubmitPrompt even with room_agent_tools on.
                    let tree = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "ReadDirectoryTree": {
                                "session_id": room_id,
                                "attachment_id": assistant_attachment_id,
                                "path": null,
                                "max_depth": 1,
                            }
                        }),
                    )
                    .await
                    .expect("Assistant FullTerminal attachment must pass capability_context");
                    assert!(
                        tree.get("DirectoryTreeRead").is_some(),
                        "expected DirectoryTreeRead response, got {tree}"
                    );

                    let prompt_res = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "SubmitPrompt": {
                                "session_id": room_id,
                                "attachment_id": assistant_attachment_id,
                                "target_agent_id": sitter_agent_id,
                                "prompt": "check status",
                                "attachments": [],
                            }
                        }),
                    )
                    .await
                    .expect("Assistant must be allowed to SubmitPrompt using its FullTerminal attachment");
                    assert!(
                        prompt_res.get("PromptSubmitted").is_some(),
                        "expected PromptSubmitted response, got {prompt_res}"
                    );

                    // 3. Ordinary Room agent stays downgraded to AutomationOnly and cannot borrow
                    //    a FullTerminal attachment for SubmitPrompt (SB-01 preserved).
                    let sitter_attached = kernel_request(
                        &router,
                        &sitter_token,
                        serde_json::json!({
                            "AttachToSession": {
                                "session_id": room_id,
                                "client_id": "sitter-wants-full",
                                "capability_level": "FullTerminal",
                            }
                        }),
                    )
                    .await
                    .expect("sitter attach should still succeed as AutomationOnly");
                    assert_eq!(
                        sitter_attached["SessionAttached"]["attachment"]["capability_level"],
                        "AutomationOnly",
                        "ordinary Room agent must stay downgraded to AutomationOnly"
                    );
                    let sitter_borrow_err = kernel_request(
                        &router,
                        &sitter_token,
                        serde_json::json!({
                            "SubmitPrompt": {
                                "session_id": room_id,
                                "attachment_id": assistant_attachment_id,
                                "target_agent_id": sitter_agent_id,
                                "prompt": "borrow full terminal",
                                "attachments": [],
                            }
                        }),
                    )
                    .await
                    .expect_err("ordinary Room agent must not borrow a FullTerminal attachment");
                    assert!(
                        sitter_borrow_err.contains("automated prompts require an automated attachment"),
                        "unexpected sitter refusal: {sitter_borrow_err}"
                    );

                    // 4. External agent stays downgraded to AutomationOnly and cannot borrow a
                    //    FullTerminal attachment for SubmitPrompt.
                    let external_grant = router
                        .runtime_state()
                        .insert_access_grant_for_test(&room_id);
                    let ext_attach_req = LocalDaemonRequest::AttachToSession(
                        AttachToSessionRequest {
                            session_id: room_id.clone(),
                            client_id: "external-wants-full".to_string(),
                            capability_level: ClientCapabilityLevel::FullTerminal,
                        },
                    );
                    let mut ext_attach_cmd = KernelCommand::from_local_request(
                        "ext-attach-2400",
                        None,
                        None,
                        &ext_attach_req,
                    );
                    ext_attach_cmd.caller.caller_id = external_grant.clone();
                    ext_attach_cmd.caller.connection_class =
                        Some(crate::local::KernelConnectionClass::ExternalAgent);
                    ext_attach_cmd.caller.user_id =
                        Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
                    let LocalDaemonResponse::SessionAttached {
                        attachment: ext_attachment,
                    } = router
                        .dispatch(ext_attach_cmd, ext_attach_req)
                        .await
                        .expect("external agent attach should succeed as AutomationOnly")
                    else {
                        panic!("expected SessionAttached for external agent");
                    };
                    assert_eq!(
                        ext_attachment.capability_level(),
                        ClientCapabilityLevel::AutomationOnly,
                        "external agent must stay downgraded to AutomationOnly"
                    );
                    let ext_prompt_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                        session_id: room_id.clone(),
                        attachment_id: assistant_attachment_id.clone(),
                        target_agent_id: Some(sitter_agent_id.clone()),
                        prompt: "external borrow full terminal".to_string(),
                        attachments: vec![],
                    });
                    let mut ext_prompt_cmd = KernelCommand::from_local_request(
                        "ext-prompt-2400",
                        None,
                        None,
                        &ext_prompt_req,
                    );
                    ext_prompt_cmd.caller.caller_id = external_grant;
                    ext_prompt_cmd.caller.connection_class =
                        Some(crate::local::KernelConnectionClass::ExternalAgent);
                    ext_prompt_cmd.caller.user_id =
                        Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
                    let ext_borrow_err = router
                        .dispatch(ext_prompt_cmd, ext_prompt_req)
                        .await
                        .expect_err("external agent must not borrow a FullTerminal attachment");
                    assert!(
                        ext_borrow_err
                            .to_string()
                            .contains("automated prompts require an automated attachment"),
                        "unexpected external-agent refusal: {ext_borrow_err}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_exports_redacted_debug_bundle_while_sitter_guest_and_external_stay_refused() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_debug_bundle");
                    let log_dir = home.path().join("logs");
                    std::fs::create_dir_all(&log_dir).unwrap();
                    std::env::set_var("CHARIOX_LOG_DIR", &log_dir);
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (_assistant, assistant_token, sitter_token) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    let (room_id, sitter_id, guest_agent_token) = {
                        let mut app = app.lock().await;
                        let room_id = app
                            .sessions()
                            .list_sessions()
                            .into_iter()
                            .find(|session| session.assistant().is_none())
                            .expect("sitter room")
                            .id()
                            .to_string();
                        let sitter_id = app
                            .agents()
                            .get_session_agents(&room_id)
                            .into_iter()
                            .next()
                            .expect("sitter agent")
                            .id()
                            .to_string();
                        let (_, invite) = app
                            .sessions_mut()
                            .create_session_invite(
                                &room_id,
                                "invite-guest-debug".to_string(),
                                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                                None,
                                Some(1),
                                crate::session::CollaborationLevel::Full,
                            )
                            .unwrap();
                        app.sessions_mut()
                            .join_session_invite(
                                &room_id,
                                invite.invite_id(),
                                "guest-user".to_string(),
                                1,
                            )
                            .unwrap();
                        let session = app.sessions().get_session(&room_id).unwrap();
                        app.update_session_projection(session);
                        let mut guest_agent_req =
                            crate::agent::CreateAgentRequest::new(room_id.clone(), "dev-stub");
                        guest_agent_req.alias = Some("guest-agent".to_string());
                        guest_agent_req.owner_user_id = "guest-user".to_string();
                        guest_agent_req.works_for_a_guest = true;
                        let guest_agent = app.spawn_agent(guest_agent_req).unwrap();
                        let guest_agent_token = launch_test_provider(
                            &mut app,
                            &room_id,
                            guest_agent.id(),
                            "dev-stub",
                            "dev-stub",
                            "model",
                        )
                        .runtime_mcp_auth_token()
                        .unwrap()
                        .to_string();
                        (room_id, sitter_id, guest_agent_token)
                    };

                    let bearer_secret = "tok-bearer-secret-998877665544332211";
                    let api_key_secret = "sk-ant-api03-debugbundle998877665544332211";
                    let room_vault_secret = "plainroomvaultvalue99887766";
                    let browser_vault_secret = "plainbrowservaultvalue44556677";
                    router
                        .runtime_state()
                        .owned
                        .room_secret_observations
                        .register(&room_id, room_vault_secret)
                        .unwrap();
                    let browser_scope =
                        crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key("local");
                    router
                        .runtime_state()
                        .owned
                        .kernel_browser_secret_observations
                        .register(&browser_scope, browser_vault_secret)
                        .unwrap();
                    std::fs::write(
                        log_dir.join("daemon-test.ndjson"),
                        format!(
                            "{}\n",
                            serde_json::json!({
                                "timestamp_ms": 1_700_000_000_000u64,
                                "session_id": room_id,
                                "message": format!(
                                    "hello-debug-line Authorization: Bearer {bearer_secret} room={room_vault_secret} browser={browser_vault_secret}"
                                ),
                                "api_key": api_key_secret,
                            })
                        ),
                    )
                    .unwrap();

                    let export_req = LocalDaemonRequest::ExportDebugBundle(
                        crate::local::ExportDebugBundleRequest {
                            session_id: room_id.clone(),
                            bundle_label: Some("assistant-bundle".to_string()),
                            limit: Some(50),
                        },
                    );
                    let export_json = serde_json::to_value(&export_req).unwrap();

                    // 1. Assistant exports a debug bundle; any secret-shaped fields/tokens are redacted.
                    let exported = kernel_request(&router, &assistant_token, export_json.clone())
                        .await
                        .expect("Assistant must be able to export a debug bundle");
                    let logs_path = exported["DebugBundleExported"]["logs_path"]
                        .as_str()
                        .expect("logs_path");
                    let logs_body = std::fs::read_to_string(logs_path).unwrap();
                    assert!(
                        logs_body.contains("hello-debug-line"),
                        "expected session log line in bundle: {logs_body}"
                    );
                    for leaked in [
                        bearer_secret,
                        api_key_secret,
                        room_vault_secret,
                        browser_vault_secret,
                    ] {
                        assert!(
                            !logs_body.contains(leaked),
                            "debug bundle must not contain key/token/Vault value `{leaked}`: {logs_body}"
                        );
                    }

                    // 2. Ordinary owner Room agent also exports a redacted debug bundle (row 2782)
                    //    with the exact same redaction and zero added secrets.
                    let sitter_exported =
                        kernel_request(&router, &sitter_token, export_json.clone())
                            .await
                            .expect("ordinary owner Room agent must be able to export a debug bundle");
                    let sitter_logs_path = sitter_exported["DebugBundleExported"]["logs_path"]
                        .as_str()
                        .expect("sitter logs_path");
                    let sitter_logs_body = std::fs::read_to_string(sitter_logs_path).unwrap();
                    assert!(
                        sitter_logs_body.contains("hello-debug-line"),
                        "expected session log line in ordinary agent bundle: {sitter_logs_body}"
                    );
                    for leaked in [
                        bearer_secret,
                        api_key_secret,
                        room_vault_secret,
                        browser_vault_secret,
                    ] {
                        assert!(
                            !sitter_logs_body.contains(leaked),
                            "ordinary agent debug bundle must not contain key/token/Vault value `{leaked}`: {sitter_logs_body}"
                        );
                    }

                    let copy = LocalDaemonRequest::StartManagedContextTransfer(Box::new(
                        crate::local::StartManagedContextTransferRequest {
                            ticket: None,
                            owner_managed: Some(serde_json::from_value(serde_json::json!({
                                "target":{"relayRealmId":"realm","machineId":"studio","kernelId":"other",
                                    "relayPublicKey":"test","keyThumbprint":"test"},
                                "contextSelection":{"kernelContext":"source_kernel_without_credentials",
                                    "developmentSetup":{"kind":"empty"}}
                            })).unwrap()),
                            interactive:true, launch_id:None,
                        }));
                    let copy_json = serde_json::to_value(&copy).unwrap();
                    // Only the owner's own callers get as far as the offline source.
                    for token in [&assistant_token, &sitter_token] {
                        let error = kernel_request(&router, token, copy_json.clone()).await.unwrap_err();
                        assert!(error.contains("not connected to Chariox Cloud"), "owner copy: {error}");
                    }
                    // 2b. Guest check in front: once a guest writes in the ordinary owner agent's
                    //     active turn (admitted by `launch_test_provider` when `room_agent_tools`
                    //     is enabled), debug bundle export is refused.
                    router
                        .runtime_state()
                        .note_someone_writes(
                            &room_id,
                            &sitter_id,
                            Ok((crate::session::PromptWriter::Guest, None)),
                        )
                        .expect("sitter already has an active turn to mark guest-written");
                    let sitter_session = router
                        .runtime_state()
                        .session_snapshot(&room_id)
                        .await
                        .unwrap();
                    assert!(
                        router
                            .runtime_state()
                            .a_guest_wrote_in_the_turn(&sitter_session, &sitter_id),
                        "sitter turn must be marked guest-written before export attempt"
                    );
                    let guest_turn_refused =
                        kernel_request(&router, &sitter_token, export_json.clone())
                            .await
                            .unwrap_err();
                    assert!(
                        guest_turn_refused.contains("Only the person"),
                        "owner agent acting on a guest-written turn must be refused: {guest_turn_refused}"
                    );

                    let denied = kernel_request(&router, &sitter_token, copy_json.clone()).await.unwrap_err();
                    assert!(denied.contains("Only the person"), "guest-written copy: {denied}");
                    let foreign = kernel_request(&router, &guest_agent_token, copy_json).await.unwrap_err();
                    assert!(!foreign.contains("not connected to Chariox Cloud"), "foreign agent reached transfer: {foreign}");

                    // 3. Guest (invited guest terminal, uninvited guest terminal, and guest Room
                    //    agent) stays refused.
                    for user in ["guest-user", "stranger-user"] {
                        let mut guest_cmd = remote_command_for_request(&export_req, Some(user));
                        guest_cmd.caller.connection_class =
                            Some(crate::local::KernelConnectionClass::Terminal);
                        assert!(
                            router
                                .dispatch(guest_cmd, export_req.clone())
                                .await
                                .is_err(),
                            "{user} terminal must stay refused from exporting debug bundle"
                        );
                    }
                    assert!(
                        kernel_request(&router, &guest_agent_token, export_json)
                            .await
                            .is_err(),
                        "guest Room agent must stay refused from exporting debug bundle"
                    );

                    // 4. Outside / external agent (even with an approved access grant) stays refused.
                    let external_grant = router
                        .runtime_state()
                        .insert_access_grant_for_test(&room_id);
                    let mut ext_cmd = KernelCommand::from_local_request(
                        "ext-debug-bundle",
                        None,
                        None,
                        &export_req,
                    );
                    ext_cmd.caller.caller_id = external_grant;
                    ext_cmd.caller.connection_class =
                        Some(crate::local::KernelConnectionClass::ExternalAgent);
                    ext_cmd.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
                    let mut external_copy = KernelCommand::from_local_request("outside-copy", None, None, &copy);
                    external_copy.caller = ext_cmd.caller.clone();
                    let denied = router.dispatch(external_copy, copy).await.unwrap_err();
                    assert!(!denied.to_string().contains("not connected to Chariox Cloud"), "external copy: {denied}");
                    let ext_err = router
                        .dispatch(ext_cmd, export_req)
                        .await
                        .expect_err("external agent must stay refused from exporting debug bundle");
                    assert!(
                        ext_err.to_string().contains("Only the person")
                            || ext_err.to_string().contains("not allowed"),
                        "unexpected external-agent refusal: {ext_err}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

/// An export that waits for another one still scrubs a browser profile that came meanwhile.
#[test]
fn waiting_debug_bundle_export_scrubs_a_browser_profile_added_while_it_waited() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("waiting_debug_bundle");
                    let log_dir = home.path().join("logs");
                    std::fs::create_dir_all(&log_dir).unwrap();
                    std::env::set_var("CHARIOX_LOG_DIR", &log_dir);
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let created = owner(
                        &router,
                        serde_json::json!({"CreateSession": {
                            "workspace_id": home.path(), "worktree_id": home.path(),
                        }}),
                    )
                    .await
                    .unwrap();
                    let created = serde_json::to_value(created).unwrap();
                    let room_id = created["SessionCreated"]["session"]["id"]
                        .as_str()
                        .expect("Room id")
                        .to_string();
                    let secret = "plainlatebrowservalue66778899";
                    std::fs::write(
                        log_dir.join("daemon-test.ndjson"),
                        format!(
                            "{}\n",
                            serde_json::json!({
                                "timestamp_ms": 1_700_000_000_000u64,
                                "session_id": room_id,
                                "message": format!("late-profile-line typed={secret}"),
                            })
                        ),
                    )
                    .unwrap();

                    let (running, first_runs) = tokio::sync::oneshot::channel();
                    let (release, released) = std::sync::mpsc::channel::<()>();
                    let first = tokio::spawn(crate::runtime::debug_bundle_control::in_export_turn(
                        move || {
                            running.send(()).expect("test waits");
                            Ok(released
                                .recv_timeout(std::time::Duration::from_secs(20))
                                .is_ok())
                        },
                    ));
                    first_runs.await.expect("the first export should run");

                    let waiting = owner(
                        &router,
                        serde_json::json!({"ExportDebugBundle": {
                            "session_id": room_id, "bundle_label": "late", "limit": 50,
                        }}),
                    );
                    let meanwhile = async {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        let host = &router.runtime_state().owned.kernel_browser_host;
                        let scope =
                            crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                                "late-user",
                            );
                        std::fs::create_dir_all(host.root.join(&scope)).unwrap();
                        router
                            .runtime_state()
                            .owned
                            .kernel_browser_secret_observations
                            .register(&scope, secret)
                            .unwrap();
                        release.send(()).expect("the first export still runs");
                    };
                    let (exported, ()) = tokio::join!(waiting, meanwhile);
                    assert!(first.await.unwrap().unwrap(), "the second export waited");

                    let exported = serde_json::to_value(exported.unwrap()).unwrap();
                    let logs = std::fs::read_to_string(
                        exported["DebugBundleExported"]["logs_path"]
                            .as_str()
                            .expect("logs_path"),
                    )
                    .unwrap();
                    assert!(logs.contains("late-profile-line"), "{logs}");
                    assert!(
                        !logs.contains(secret),
                        "a value of the new browser profile leaked: {logs}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_grants_app_to_owner_agent_while_sitter_guest_and_external_stay_refused() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistant_app_grant_parity");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (_assistant, assistant_token, sitter_token) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    crate::durable_state::app_state::fixture_named_installation(
                        &router.runtime_state().owned.durable_state_store,
                        crate::session::DEFAULT_LOCAL_USER_ID,
                        "installed",
                    );

                    let (room_id, sitter_id, target_b_id, guest_agent_token) = {
                        let mut app = app.lock().await;
                        let room_id = app
                            .sessions()
                            .list_sessions()
                            .into_iter()
                            .find(|session| session.assistant().is_none())
                            .expect("sitter room")
                            .id()
                            .to_string();
                        let sitter_id = app
                            .agents()
                            .get_session_agents(&room_id)
                            .into_iter()
                            .next()
                            .expect("sitter agent")
                            .id()
                            .to_string();
                        let target_b = spawn_test_agent(&mut app, &room_id, "second", "dev-stub");
                        let target_b_id = target_b.id().to_string();
                        let (_, invite) = app
                            .sessions_mut()
                            .create_session_invite(
                                &room_id,
                                "invite-guest-app".to_string(),
                                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                                None,
                                Some(1),
                                crate::session::CollaborationLevel::Private,
                            )
                            .unwrap();
                        app.sessions_mut()
                            .join_session_invite(
                                &room_id,
                                invite.invite_id(),
                                "guest-user".to_string(),
                                1,
                            )
                            .unwrap();
                        let mut guest_agent_req =
                            crate::agent::CreateAgentRequest::new(room_id.clone(), "dev-stub");
                        guest_agent_req.alias = Some("guest-agent".to_string());
                        guest_agent_req.owner_user_id = "guest-user".to_string();
                        guest_agent_req.works_for_a_guest = true;
                        let guest_agent = app.spawn_agent(guest_agent_req).unwrap();
                        let guest_agent_token = launch_test_provider(
                            &mut app,
                            &room_id,
                            guest_agent.id(),
                            "dev-stub",
                            "dev-stub",
                            "model",
                        )
                        .runtime_mcp_auth_token()
                        .unwrap()
                        .to_string();
                        (room_id, sitter_id, target_b_id, guest_agent_token)
                    };

                    // 1. Assistant grants an installed App to the owner's agent in another Room.
                    let granted = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "GrantAgentExtension": {
                                "workspace_id": null,
                                "agent_ref": sitter_id,
                                "kind": "app",
                                "name": "installed",
                            }
                        }),
                    )
                    .await
                    .expect("Assistant must be able to grant an installed App to the owner's agent");
                    assert_eq!(granted["AgentExtensionGranted"]["agent"]["id"], sitter_id);
                    assert!(
                        router
                            .runtime_state()
                            .owned
                            .agent_store
                            .get_agent(&sitter_id)
                            .unwrap()
                            .has_extension_grant(crate::extension::ExtensionKind::App, "installed"),
                        "owner's agent must now hold the App grant"
                    );

                    // 2. Ordinary Room agent stays refused for GrantAgentExtension(kind == App).
                    let sitter_refused = kernel_request(
                        &router,
                        &sitter_token,
                        serde_json::json!({
                            "GrantAgentExtension": {
                                "workspace_id": null,
                                "agent_ref": target_b_id,
                                "kind": "app",
                                "name": "installed",
                            }
                        }),
                    )
                    .await
                    .unwrap_err();
                    assert!(
                        sitter_refused.contains(
                            "owner focus and App acquisition require a terminal decision"
                        ),
                        "ordinary Room agent must stay refused: {sitter_refused}"
                    );

                    // 3. Guest (invited guest terminal, uninvited guest terminal, and guest's
                    //    Room agent) stays refused from granting an App to the owner's agent.
                    for user in ["guest-user", "stranger-user"] {
                        let req = LocalDaemonRequest::GrantAgentExtension(
                            crate::local::GrantAgentExtensionRequest {
                                workspace_id: None,
                                agent_ref: target_b_id.clone(),
                                kind: crate::local::ExtensionKind::App,
                                name: "installed".to_string(),
                                environment: None,
                                credential: None,
                                max_safety: None,
                            },
                        );
                        let mut cmd = remote_command_for_request(&req, Some(user));
                        cmd.caller.connection_class =
                            Some(crate::local::KernelConnectionClass::Terminal);
                        assert!(
                            router.dispatch(cmd, req).await.is_err(),
                            "{user} terminal must stay refused from granting an App to owner's agent"
                        );
                    }
                    assert!(
                        kernel_request(
                            &router,
                            &guest_agent_token,
                            serde_json::json!({
                                "GrantAgentExtension": {
                                    "workspace_id": null,
                                    "agent_ref": target_b_id,
                                    "kind": "app",
                                    "name": "installed",
                                }
                            }),
                        )
                        .await
                        .is_err(),
                        "guest Room agent must stay refused from granting an App"
                    );

                    // 4. Outside / external agent (even with an approved access grant) stays refused.
                    let external_grant = router
                        .runtime_state()
                        .insert_access_grant_for_test(&room_id);
                    let ext_req = LocalDaemonRequest::GrantAgentExtension(
                        crate::local::GrantAgentExtensionRequest {
                            workspace_id: None,
                            agent_ref: target_b_id.clone(),
                            kind: crate::local::ExtensionKind::App,
                            name: "installed".to_string(),
                            environment: None,
                            credential: None,
                            max_safety: None,
                        },
                    );
                    let mut ext_cmd =
                        KernelCommand::from_local_request("ext-app-grant", None, None, &ext_req);
                    ext_cmd.caller.caller_id = external_grant;
                    ext_cmd.caller.connection_class =
                        Some(crate::local::KernelConnectionClass::ExternalAgent);
                    ext_cmd.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
                    let ext_err = router
                        .dispatch(ext_cmd, ext_req)
                        .await
                        .expect_err("external agent must stay refused from granting an App");
                    assert!(
                        ext_err.to_string().contains(
                            "owner focus and App acquisition require a terminal decision"
                        ),
                        "unexpected external-agent refusal: {ext_err}"
                    );
                    assert!(
                        !router
                            .runtime_state()
                            .owned
                            .agent_store
                            .get_agent(&target_b_id)
                            .unwrap()
                            .has_extension_grant(crate::extension::ExtensionKind::App, "installed"),
                        "refused callers must not have granted the App to target_b"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_submits_prompt_with_explicit_skills_while_sitter_guest_and_external_stay_refused() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    use crate::skill::v2::{SkillSelection, SkillsV2Request, SkillsV2Response};

                    let home = crate::test_support::TestWorktree::new("assistant_prompt_skills");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (_assistant, assistant_token, sitter_token) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    let (room_id, project_id, sitter_id, attachment_id, guest_agent_token) = {
                        let mut app = app.lock().await;
                        let session = app
                            .sessions()
                            .list_sessions()
                            .into_iter()
                            .find(|session| session.assistant().is_none())
                            .expect("sitter room");
                        let room_id = session.id().to_string();
                        let project_id = session.project_id().to_string();
                        let sitter_id = app
                            .agents()
                            .get_session_agents(&room_id)
                            .into_iter()
                            .next()
                            .expect("sitter agent")
                            .id()
                            .to_string();
                        let attachment = crate::app::KernelSessionService::new(&mut app)
                            .attach(crate::attachment::AttachRequest::new(
                                &room_id,
                                "assistant-skills-attach",
                                crate::attachment::ClientCapabilityLevel::FullTerminal,
                            ))
                            .unwrap();
                        let (_, invite) = app
                            .sessions_mut()
                            .create_session_invite(
                                &room_id,
                                "invite-guest-skills".to_string(),
                                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                                None,
                                Some(1),
                                crate::session::CollaborationLevel::Private,
                            )
                            .unwrap();
                        app.sessions_mut()
                            .join_session_invite(
                                &room_id,
                                invite.invite_id(),
                                "guest-user".to_string(),
                                1,
                            )
                            .unwrap();
                        let mut guest_agent_req =
                            crate::agent::CreateAgentRequest::new(room_id.clone(), "dev-stub");
                        guest_agent_req.alias = Some("guest-agent".to_string());
                        guest_agent_req.owner_user_id = "guest-user".to_string();
                        guest_agent_req.works_for_a_guest = true;
                        let guest_agent = app.spawn_agent(guest_agent_req).unwrap();
                        let guest_agent_token = launch_test_provider(
                            &mut app,
                            &room_id,
                            guest_agent.id(),
                            "dev-stub",
                            "dev-stub",
                            "model",
                        )
                        .runtime_mcp_auth_token()
                        .unwrap()
                        .to_string();
                        (
                            room_id,
                            project_id,
                            sitter_id,
                            attachment.id().to_string(),
                            guest_agent_token,
                        )
                    };

                    let installed_rev = crate::test_support::install_skill_through_requests(
                        &router,
                        "probe-one",
                        0,
                    )
                    .await;
                    let LocalDaemonResponse::SkillsV2 {
                        result: SkillsV2Response::Catalog { skills, .. },
                    } = router
                        .runtime_state()
                        .execute_skills_catalog_request(
                            SkillsV2Request::Catalog {
                                project_id: Some(project_id),
                                agent_id: None,
                            },
                            crate::session::DEFAULT_LOCAL_USER_ID.to_owned(),
                        )
                        .await
                        .unwrap()
                    else {
                        panic!("expected SkillsV2 catalog response");
                    };
                    let skill_id = skills[0].skill.id.clone();
                    let selection = SkillSelection::Chariox {
                        skill_id,
                        name: "probe-one".into(),
                        catalog_revision: installed_rev,
                    };
                    let submit_request = LocalDaemonRequest::SkillsV2(SkillsV2Request::Submit {
                        session_id: room_id.clone(),
                        attachment_id: attachment_id.clone(),
                        target_agent_id: sitter_id.clone(),
                        prompt: "run with explicit skill\n".into(),
                        attachments: Vec::new(),
                        selections: vec![selection],
                    });
                    let submit_json = serde_json::to_value(&submit_request).unwrap();

                    // 1. Assistant submits a prompt with explicit skill selections.
                    let submitted = kernel_request(&router, &assistant_token, submit_json.clone())
                        .await
                        .expect("Assistant must be able to submit a prompt with explicit skills");
                    assert!(
                        submitted["SkillsV2"]["result"]["kind"] == "submitted"
                            && submitted["SkillsV2"]["result"]["session_id"] == room_id,
                        "unexpected submit response: {submitted}"
                    );

                    // 2. Ordinary Room agent stays refused for explicit skill selections.
                    let sitter_refused =
                        kernel_request(&router, &sitter_token, submit_json.clone())
                            .await
                            .unwrap_err();
                    assert!(
                        sitter_refused.contains(
                            "explicit skill selections require an authenticated user terminal"
                        ),
                        "ordinary Room agent must stay refused: {sitter_refused}"
                    );

                    // 3. Guest (invited guest terminal targeting owner's agent, uninvited guest
                    //    terminal, and guest Room agent) stays refused.
                    for user in ["guest-user", "stranger-user"] {
                        let mut cmd = remote_command_for_request(&submit_request, Some(user));
                        cmd.caller.connection_class =
                            Some(crate::local::KernelConnectionClass::Terminal);
                        assert!(
                            router.dispatch(cmd, submit_request.clone()).await.is_err(),
                            "{user} terminal must stay refused from submitting to owner's agent"
                        );
                    }
                    assert!(
                        kernel_request(&router, &guest_agent_token, submit_json)
                            .await
                            .is_err(),
                        "guest Room agent must stay refused from submitting explicit skills"
                    );

                    // 4. Outside / external agent (even with an approved access grant) stays refused.
                    let external_grant = router
                        .runtime_state()
                        .insert_access_grant_for_test(&room_id);
                    let mut ext_cmd = KernelCommand::from_local_request(
                        "ext-skills-submit",
                        None,
                        None,
                        &submit_request,
                    );
                    ext_cmd.caller.caller_id = external_grant;
                    ext_cmd.caller.connection_class =
                        Some(crate::local::KernelConnectionClass::ExternalAgent);
                    ext_cmd.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
                    let ext_err = router
                        .dispatch(ext_cmd, submit_request)
                        .await
                        .expect_err("external agent must stay refused from explicit skill submit");
                    assert!(
                        ext_err.to_string().contains(
                            "explicit skill selections require an authenticated user terminal"
                        ),
                        "unexpected external-agent refusal: {ext_err}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn assistant_locks_vault_while_sitter_guest_and_external_stay_refused() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    const PASSKEY: &str = "vault-lock-test-passkey-1234";
                    let home = crate::test_support::TestWorktree::new("assistant_vault_lock");
                    let vault = home.path().join(".vault").join("assistant-lock-vault.json");
                    crate::secret::create_chariox_encrypted_vault_for_test(&vault, PASSKEY)
                        .unwrap();
                    crate::secret::unlock_chariox_encrypted_vault(
                        &vault,
                        PASSKEY,
                        crate::secret::VaultUnlockLease::KernelShutdown,
                    )
                    .unwrap();
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    config.user_config.credential_vault.backend =
                        crate::config::CredentialVaultBackend::CharioxEncrypted;
                    config.user_config.credential_vault.path = vault.display().to_string();
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (_assistant, assistant_token, sitter_token) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    let (room_id, guest_agent_token) = {
                        let mut app = app.lock().await;
                        let room_id = app
                            .sessions()
                            .list_sessions()
                            .into_iter()
                            .find(|session| session.assistant().is_none())
                            .expect("sitter room")
                            .id()
                            .to_string();
                        let (_, invite) = app
                            .sessions_mut()
                            .create_session_invite(
                                &room_id,
                                "invite-guest-lock".to_string(),
                                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                                None,
                                Some(1),
                                crate::session::CollaborationLevel::Private,
                            )
                            .unwrap();
                        app.sessions_mut()
                            .join_session_invite(
                                &room_id,
                                invite.invite_id(),
                                "guest-user".to_string(),
                                1,
                            )
                            .unwrap();
                        let mut guest_agent_req =
                            crate::agent::CreateAgentRequest::new(room_id.clone(), "dev-stub");
                        guest_agent_req.alias = Some("guest-agent".to_string());
                        guest_agent_req.owner_user_id = "guest-user".to_string();
                        guest_agent_req.works_for_a_guest = true;
                        let guest_agent = app.spawn_agent(guest_agent_req).unwrap();
                        let guest_agent_token = launch_test_provider(
                            &mut app,
                            &room_id,
                            guest_agent.id(),
                            "dev-stub",
                            "dev-stub",
                            "model",
                        )
                        .runtime_mcp_auth_token()
                        .unwrap()
                        .to_string();
                        (room_id, guest_agent_token)
                    };

                    // 1. Assistant locks the unlocked Vault; locking protects without exposing secrets.
                    let locked = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({ "LockCredentialVault": null }),
                    )
                    .await
                    .expect("Assistant must be able to lock the Vault");
                    assert_eq!(locked["CredentialVaultLocked"]["status"]["unlocked"], false);
                    assert!(
                        !crate::secret::chariox_encrypted_vault_status(&vault)
                            .unwrap()
                            .unlocked,
                        "Vault must be locked after Assistant LockCredentialVault"
                    );

                    // Re-unlock as owner to prove non-Assistant callers stay refused.
                    crate::secret::unlock_chariox_encrypted_vault(
                        &vault,
                        PASSKEY,
                        crate::secret::VaultUnlockLease::KernelShutdown,
                    )
                    .unwrap();
                    assert!(
                        crate::secret::chariox_encrypted_vault_status(&vault)
                            .unwrap()
                            .unlocked
                    );

                    // 2. Ordinary Room agent stays refused.
                    let sitter_refused = kernel_request(
                        &router,
                        &sitter_token,
                        serde_json::json!({ "LockCredentialVault": null }),
                    )
                    .await
                    .unwrap_err();
                    assert!(
                        sitter_refused
                            .contains("Only the owner of this machine can lock its Vault"),
                        "ordinary Room agent must stay refused: {sitter_refused}"
                    );

                    // 3. Guest (terminal and guest Room agent) stays refused.
                    for user in ["guest-user", "stranger-user"] {
                        let req = LocalDaemonRequest::LockCredentialVault(
                            crate::local::LockCredentialVaultRequest,
                        );
                        let mut cmd = remote_command_for_request(&req, Some(user));
                        cmd.caller.connection_class =
                            Some(crate::local::KernelConnectionClass::Terminal);
                        assert!(
                            router.dispatch(cmd, req).await.is_err(),
                            "{user} terminal must stay refused from locking the Vault"
                        );
                    }
                    assert!(
                        kernel_request(
                            &router,
                            &guest_agent_token,
                            serde_json::json!({ "LockCredentialVault": null }),
                        )
                        .await
                        .is_err(),
                        "guest Room agent must stay refused from locking the Vault"
                    );

                    // 4. Outside / external agent (even with an approved access grant) stays refused.
                    let external_grant = router
                        .runtime_state()
                        .insert_access_grant_for_test(&room_id);
                    let ext_req = LocalDaemonRequest::LockCredentialVault(
                        crate::local::LockCredentialVaultRequest,
                    );
                    let mut ext_cmd =
                        KernelCommand::from_local_request("ext-vault-lock", None, None, &ext_req);
                    ext_cmd.caller.caller_id = external_grant;
                    ext_cmd.caller.connection_class =
                        Some(crate::local::KernelConnectionClass::ExternalAgent);
                    ext_cmd.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
                    let ext_err = router
                        .dispatch(ext_cmd, ext_req)
                        .await
                        .expect_err("external agent must stay refused from locking the Vault");
                    assert!(
                        ext_err
                            .to_string()
                            .contains("Only the owner of this machine can lock its Vault"),
                        "unexpected external-agent refusal: {ext_err}"
                    );
                    assert!(
                        crate::secret::chariox_encrypted_vault_status(&vault)
                            .unwrap()
                            .unlocked,
                        "refused callers must leave the Vault unlocked"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn row_2960_assistant_cloud_pairing_link_refusal_and_self_hosted_guidance() {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let expected_refusal = "This machine is in Chariox Cloud and needs no pairing link. Open Chariox in the other browser and sign in with the same account.";
                    let home = crate::test_support::TestWorktree::new("assistant_row_2960");
                    std::env::set_var("CHARIOX_HOME", home.path().join("home"));
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    config.relay_url = Some("wss://cloud-relay.example.test".into());
                    config.relay_token = Some("synthetic-cloud-relay-token".into());
                    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
                        api_url: "https://cloud.example.test".into(),
                        email: "owner@example.test".into(),
                        account_id: "acct-1".into(),
                        user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                        account_slug: "owner".into(),
                        realm_id: "realm-1".into(),
                        relay_url: "wss://cloud-relay.example.test".into(),
                        issuer_id: "issuer-1".into(),
                        kernel_credential: Some("synthetic-kernel-credential".into()),
                        ..Default::default()
                    });
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let (_assistant, assistant_token, _) =
                        ensure_assistant_and_sitter(&home, &app, &router).await;

                    for req in [
                        serde_json::json!({ "CreateTerminalPairingLink": {} }),
                        serde_json::json!({ "CreateTerminalPairingLink": { "terminal_type": "web" } }),
                    ] {
                        let err = kernel_request(&router, &assistant_token, req.clone())
                            .await
                            .expect_err("Assistant on Cloud must be refused browser/untyped pairing link");
                        assert!(
                            err.contains(expected_refusal),
                            "unexpected refusal for {req}: {err}"
                        );
                    }

                    let terminals = serde_json::to_value(
                        owner(&router, serde_json::json!({ "ListTerminals": null }))
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        terminals["TerminalsListed"]["terminals"]
                            .as_array()
                            .unwrap()
                            .len(),
                        0,
                        "refused Cloud pairing links must leave ListTerminals empty"
                    );

                    let cli_link = kernel_request(
                        &router,
                        &assistant_token,
                        serde_json::json!({
                            "CreateTerminalPairingLink": {
                                "terminal_type": "cli",
                                "alias": "Cloud CLI"
                            }
                        }),
                    )
                    .await
                    .expect("Assistant explicit CLI pairing link on Cloud must stay allowed");
                    assert!(
                        cli_link.get("TerminalPairingLinkCreated").is_some(),
                        "{cli_link}"
                    );

                    let instructions = include_str!(
                        "../../../../base/src/provider/assistant_runtime_instructions.md"
                    );
                    assert!(
                        instructions.contains("Settings > Machines > Add this machine")
                            && instructions.contains("Chariox Cloud"),
                        "assistant instructions must state where to paste a self-hosted pairing link and how Cloud connects another browser"
                    );
                    let tool_desc =
                        crate::runtime::state::tool_dispatch::sudo_tool_spec().description;
                    assert!(
                        tool_desc.contains("Settings > Machines > Add this machine")
                            && tool_desc.contains("Chariox Cloud"),
                        "chariox_kernel_request description must state where to paste a self-hosted pairing link and how Cloud connects another browser"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}
