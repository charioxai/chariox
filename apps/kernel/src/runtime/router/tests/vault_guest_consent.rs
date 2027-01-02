// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2773 (piece 1 — Vault): a guest's words never store, change, delete, or import a Vault
//! entry, Vault-backed project secret, provider sign-in, App sign-in, or Wi-Fi password, whether
//! called locally, from a background job, through MCP tools, or forwarded from another machine.
//!
//! Each test verifies both sides of the rule:
//! - Changing the Vault on a guest's words (or from an unverified remote machine or a guest's
//!   background job) is refused with the shared sentence from `owner_consent.rs`.
//! - The owner's own client, the owner's own agent on a non-guest turn, and (outside Vault
//!   unlock/reveal/copy) the owner's accepted outside agent go through without a card.
//! - Using an existing Vault entry (fill, stored-key HTTP request, reading the Environment),
//!   asking the owner to unlock (`manage_credential_vault` `popup`/`extend`/`lock`), an
//!   Assistant's `LockCredentialVault`, and a collaborator managing their own provider or App
//!   accounts at their own client all stay open.

use super::*;
use crate::config::{
    CredentialVaultBackend, UserCredentialConfig, UserCredentialInjectionConfig,
    UserCredentialSourceConfig, VaultUseBinding, VaultUseTarget, VaultValueKind,
};
use crate::local::api::{
    DeleteProviderAccountProfileDataRequest, RefreshProviderAccountProfileRequest,
    RemoveProviderAccountProfileRequest,
};
use crate::local::{
    CancelAppOAuthRequest, CancelProviderLoginRequest, CommandTarget,
    CopyVaultEntryToKernelRequest, DeleteCredentialSecretRequest, DeleteProjectRequest,
    DeviceCommand, DeviceRequest, GrantAppAccountRequest, ImportMcpServersRequest,
    ImportProjectEnvironmentEntriesRequest, KernelConnectionClass, LockCredentialVaultRequest,
    LogoutProviderRequest, ManageCredentialVaultRequest, OnBehalfOf, OwnerVaultRequest,
    ProjectEnvironmentSecretSource, RegisterCredentialRequest, RemoveCredentialRequest,
    RequestVaultSecretRequest, RevokeAppAccountRequest, RunCommandOperation, RunCommandRequest,
    RunCommandResult, SendProviderLoginInputRequest, SendProviderLoginVaultEntryRequest,
    SetCredentialSecretRequest, SetProjectEnvironmentSecretRequest,
    SetProviderAccountCredentialRequest, StartAppOAuthRequest, StartProviderLoginRequest,
    UpsertCredentialRequest, WifiCommand,
};
use crate::runtime::command::ForwardedAgent;
use crate::session::{PromptWriter, SessionAssistant};
use crate::transport::relay_peer::{HomeVaultCapture, RemoteExtensionInvocationContext};
use crate::transport::runtime_tools::{
    MANAGE_CREDENTIAL_VAULT_TOOL, REQUEST_CREDENTIAL_SECRET_TOOL,
};

struct VaultConsentFixture {
    _home: crate::test_support::TestWorktree,
    app: Arc<Mutex<DaemonApp>>,
    router: CommandRouter,
    room_id: String,
    owner_agent_id: String,
    owner_agent_token: String,
    owner_agent_run_id: String,
    owner_external_grant: String,
}

async fn setup(name: &str) -> VaultConsentFixture {
    let home = crate::test_support::TestWorktree::new(name);
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.user_config.credential_vault.backend = CredentialVaultBackend::ProcessMemory;
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4)
        .with_relay_peer_authority(crate::runtime::relay_peer_authority::test_peer_authority(
            "worker-kernel",
        ));
    let (room_id, owner_agent_id, owner_agent_token, owner_agent_run_id) = {
        let mut locked = app.lock().await;
        let folder = home.path().join("room");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        let (room, agent) = crate::app::KernelSessionService::new(&mut locked)
            .create_session(CreateSessionRequest::new(folder.clone(), folder))
            .unwrap();
        // `launch_test_provider` admits a live Room turn when `room_agent_tools` is enabled.
        let run = launch_test_provider(
            &mut locked,
            room.id(),
            agent.id(),
            "dev-stub",
            "dev-stub",
            "model",
        );
        (
            room.id().to_string(),
            agent.id().to_string(),
            run.runtime_mcp_auth_token().unwrap().to_string(),
            run.id().to_string(),
        )
    };
    let owner_external_grant = router
        .runtime_state()
        .insert_access_grant_for_test(&room_id);
    VaultConsentFixture {
        _home: home,
        app,
        router,
        room_id,
        owner_agent_id,
        owner_agent_token,
        owner_agent_run_id,
        owner_external_grant,
    }
}

async fn bind_remote_worker(fixture: &VaultConsentFixture) -> RemoteExtensionInvocationContext {
    let home_kernel_id = {
        let locked = fixture.app.lock().await;
        locked
            .agents()
            .bind_remote_execution(
                &fixture.owner_agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel".into(),
                    worker_machine_id: "worker-machine".into(),
                    execution_lease_id: "lease-1".into(),
                    leased_agent_id: "worker-agent".into(),
                    active_worker_provider_run_id: Some("worker-run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        locked.config().daemon_id.clone()
    };
    RemoteExtensionInvocationContext {
        home_kernel_id,
        home_session_id: fixture.room_id.clone(),
        home_agent_id: fixture.owner_agent_id.clone(),
        leased_agent_id: "worker-agent".into(),
        worker_provider_run_id: "worker-run".into(),
        worker_kernel_id: Some("worker-kernel".into()),
        worker_machine_id: Some("worker-machine".into()),
    }
}

fn owner_reach_command(
    run_id: &str,
    agent_id: &str,
    request: &LocalDaemonRequest,
) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("owner-reach", None, None, request);
    command.caller.caller_id = format!("reach:{run_id}");
    command.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    command.caller.user_id = Some(DEFAULT_LOCAL_USER_ID.to_string());
    command.caller.metaagent_id = Some(agent_id.to_string());
    command.provider_run_id = Some(run_id.to_string());
    command
}

fn assistant_reach_command(run_id: &str, request: &LocalDaemonRequest) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("assistant-reach", None, None, request);
    command.caller.caller_id = format!("reach:{run_id}");
    command.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    command.caller.user_id = Some(DEFAULT_LOCAL_USER_ID.to_string());
    command.caller.metaagent_id = None;
    command.provider_run_id = Some(run_id.to_string());
    command
}

fn external_agent_command(
    grant_id: &str,
    user_id: &str,
    request: &LocalDaemonRequest,
) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("ext-agent", None, None, request);
    command.caller.caller_id = grant_id.to_string();
    command.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
    command.caller.user_id = Some(user_id.to_string());
    command
}

fn guest_agent_command(request: &LocalDaemonRequest) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("guest-agent", None, None, request);
    command.caller.caller_id = "reach:guest-run".to_string();
    command.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    command.caller.user_id = Some("guest-user-1".to_string());
    command.caller.metaagent_id = Some("guest-agent-1".to_string());
    command.provider_run_id = Some("guest-run".to_string());
    command
}

fn forwarded_command(
    on_behalf: &OnBehalfOf,
    request: &LocalDaemonRequest,
    assistant_origin: Option<&str>,
) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("forwarded-vault", None, None, request);
    command.caller.caller_id = on_behalf.grant_id.clone();
    command.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
    command.caller.user_id = Some(DEFAULT_LOCAL_USER_ID.to_string());
    command.forwarded_for_agent = Some(ForwardedAgent::of(on_behalf));
    command.forwarded_assistant_origin = assistant_origin.map(str::to_string);
    command
}

fn terminal_command(user_id: &str, request: &LocalDaemonRequest) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("terminal", None, None, request);
    command.caller.caller_id = format!("terminal-{user_id}");
    command.caller.connection_class = Some(KernelConnectionClass::Terminal);
    command.caller.user_id = Some(user_id.to_string());
    command
}

fn unclassified_command(request: &LocalDaemonRequest) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("unclassified", None, None, request);
    command.caller.caller_id = "internal-none".to_string();
    command.caller.connection_class = None;
    command.caller.user_id = Some(DEFAULT_LOCAL_USER_ID.to_string());
    command
}

fn mark_guest_wrote_in_turn(fixture: &VaultConsentFixture) {
    fixture
        .router
        .runtime_state()
        .note_someone_writes(
            &fixture.room_id,
            &fixture.owner_agent_id,
            Ok((PromptWriter::Guest, None)),
        )
        .expect("active turn accepts guest writer mark");
}

fn sample_credential_config() -> UserCredentialConfig {
    UserCredentialConfig {
        id: "example_api_token".into(),
        description: Some("Example credential for consent test".into()),
        source: UserCredentialSourceConfig::Vault {
            key: "EXAMPLE_API_TOKEN".into(),
        },
        allowed_hosts: vec!["api.example.test".into()],
        allowed_uses: vec![],
        injection: UserCredentialInjectionConfig::Header {
            name: "Authorization".into(),
            value: "Bearer {{secret}}".into(),
        },
        metadata: None,
    }
}

fn run_async<F: std::future::Future<Output = ()> + Send + 'static>(name: &str, fut: F) {
    std::thread::Builder::new()
        .name(name.into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(fut);
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

/// Local router gate (`ensure_vault_change_allowed`):
/// - Owner's own agent (owner turn) and owner's accepted outside agent pass for Vault changes,
///   imports, provider/App sign-ins, project deletion, and Wi-Fi password capture.
/// - `Who::Owner` (`OwnerVault::Reveal`, `CopyVaultEntryToKernel`) stays strictly owner-direct or
///   `Host` — refusing accepted outside agents, owner agents, AND `connection_class == None`.
/// - A collaborator at their own terminal can still manage their own provider and App accounts,
///   while feeding an entry from the owner's Vault or capturing a Wi-Fi password stays refused.
/// - Once a guest wrote in the turn, every Vault/account/sign-in write request is refused.
#[test]
fn vault_router_refuses_guest_written_turn_while_owner_and_accepted_outside_agent_pass() {
    run_async("vault-guest-router-mutations", async {
        let f = setup("vault_guest_router_mutations").await;
        let state = f.router.runtime_state();

        let set_provider_cred =
            LocalDaemonRequest::SetProviderAccountCredential(SetProviderAccountCredentialRequest {
                session_id: Some(f.room_id.clone()),
                agent_id: Some(f.owner_agent_id.clone()),
                provider: "opencode".into(),
                account_profile: "default".into(),
                value: "dummy-token".into(),
                run: false,
                overwrite: true,
            });
        let send_login_vault =
            LocalDaemonRequest::SendProviderLoginVaultEntry(SendProviderLoginVaultEntryRequest {
                login_id: "login-1".into(),
                credential_id: "example_api_token".into(),
            });
        let remove_provider_profile =
            LocalDaemonRequest::RemoveProviderAccountProfile(RemoveProviderAccountProfileRequest {
                provider: "opencode".into(),
                account_profile: "default".into(),
            });
        let delete_provider_profile_data = LocalDaemonRequest::DeleteProviderAccountProfileData(
            DeleteProviderAccountProfileDataRequest {
                provider: "opencode".into(),
                account_profile: "default".into(),
                confirmation_profile_id: "default".into(),
            },
        );
        let start_provider_login =
            LocalDaemonRequest::StartProviderLogin(StartProviderLoginRequest {
                provider: "opencode".into(),
                account_profile: "default".into(),
                method: None,
            });
        let send_provider_login_input =
            LocalDaemonRequest::SendProviderLoginInput(SendProviderLoginInputRequest {
                login_id: "login-1".into(),
                data_base64: "Y29kZQ==".into(),
            });
        let logout_provider = LocalDaemonRequest::LogoutProvider(LogoutProviderRequest {
            provider: "opencode".into(),
            account_profile: "default".into(),
            end_everywhere: false,
        });
        let start_app_oauth = LocalDaemonRequest::StartAppOAuth(StartAppOAuthRequest {
            installation_id: "com.chariox.mail".into(),
            sign_in: "google".into(),
            account: "work".into(),
            email: "alice@example.test".into(),
            present_in_session_id: None,
        });
        let grant_app_account = LocalDaemonRequest::GrantAppAccount(GrantAppAccountRequest {
            installation_id: "com.chariox.mail".into(),
            account: "work".into(),
            credential: "mail".into(),
            vault_credential_id: "example_api_token".into(),
            allow: chariox_app_package::RouteSafety::Write,
            auth_kind: None,
            tcp_endpoints: vec![],
        });
        let revoke_app_account = LocalDaemonRequest::RevokeAppAccount(RevokeAppAccountRequest {
            installation_id: "com.chariox.mail".into(),
            account: "work".into(),
        });
        let delete_project = LocalDaemonRequest::DeleteProject(DeleteProjectRequest {
            project_id: "project-1".into(),
        });
        let wifi_capture = LocalDaemonRequest::Device(DeviceRequest {
            command: DeviceCommand::Wifi(WifiCommand::Connect {
                ssid: "ExampleWiFi".into(),
                selection_id: None,
                password_ref: None,
                request_password: true,
            }),
        });

        let requests: Vec<(&str, LocalDaemonRequest)> = vec![
            (
                "SetCredentialSecret",
                LocalDaemonRequest::SetCredentialSecret(SetCredentialSecretRequest {
                    session_id: Some(f.room_id.clone()),
                    agent_id: Some(f.owner_agent_id.clone()),
                    key: "EXAMPLE_KEY".into(),
                    value: "dummy-value".into(),
                }),
            ),
            (
                "DeleteCredentialSecret",
                LocalDaemonRequest::DeleteCredentialSecret(DeleteCredentialSecretRequest {
                    session_id: Some(f.room_id.clone()),
                    agent_id: Some(f.owner_agent_id.clone()),
                    key: "EXAMPLE_KEY".into(),
                }),
            ),
            (
                "RegisterCredential",
                LocalDaemonRequest::RegisterCredential(RegisterCredentialRequest {
                    source_path: std::path::PathBuf::from("/tmp/example-credential.toml"),
                }),
            ),
            (
                "UpsertCredential",
                LocalDaemonRequest::UpsertCredential(UpsertCredentialRequest {
                    credential: sample_credential_config(),
                }),
            ),
            (
                "RemoveCredential",
                LocalDaemonRequest::RemoveCredential(RemoveCredentialRequest {
                    id: "example_api_token".into(),
                }),
            ),
            (
                "ManageCredentialVault",
                LocalDaemonRequest::ManageCredentialVault(ManageCredentialVaultRequest {
                    session_id: f.room_id.clone(),
                    agent_id: Some(f.owner_agent_id.clone()),
                }),
            ),
            ("SetProviderAccountCredential", set_provider_cred.clone()),
            ("SendProviderLoginVaultEntry", send_login_vault.clone()),
            (
                "RemoveProviderAccountProfile",
                remove_provider_profile.clone(),
            ),
            (
                "DeleteProviderAccountProfileData",
                delete_provider_profile_data.clone(),
            ),
            ("StartProviderLogin", start_provider_login.clone()),
            ("SendProviderLoginInput", send_provider_login_input.clone()),
            ("LogoutProvider", logout_provider.clone()),
            ("StartAppOAuth", start_app_oauth.clone()),
            ("GrantAppAccount", grant_app_account.clone()),
            ("RevokeAppAccount", revoke_app_account.clone()),
            ("DeleteProject", delete_project.clone()),
            (
                "Device::Wifi::Connect(request_password)",
                wifi_capture.clone(),
            ),
            (
                "OwnerVault::RunPrivileged",
                LocalDaemonRequest::OwnerVault(OwnerVaultRequest::RunPrivileged {
                    id: "example_sudo".into(),
                    argv: vec!["true".into()],
                    machine: None,
                    timeout_seconds: Some(5),
                }),
            ),
            (
                "ImportProjectEnvironmentEntries",
                LocalDaemonRequest::ImportProjectEnvironmentEntries(
                    ImportProjectEnvironmentEntriesRequest {
                        project_id: "project-1".into(),
                        operation_id: "op-1".into(),
                        source_kernel_id: "peer-1".into(),
                        entries: None,
                        checkout_path: None,
                    },
                ),
            ),
            (
                "ImportMcpServers",
                LocalDaemonRequest::ImportMcpServers(ImportMcpServersRequest {
                    workspace_id: None,
                    provider: "opencode".into(),
                    name: None,
                }),
            ),
        ];

        // Counterpart: owner turn (started in setup) and accepted outside agent pass without card.
        for (label, request) in &requests {
            let owner_cmd = owner_reach_command(&f.owner_agent_run_id, &f.owner_agent_id, request);
            assert!(
                state
                    .ensure_vault_change_allowed(&owner_cmd, request)
                    .is_ok(),
                "owner agent on an owner turn must be allowed on {label}"
            );
            let ext_cmd =
                external_agent_command(&f.owner_external_grant, DEFAULT_LOCAL_USER_ID, request);
            assert!(
                state.ensure_vault_change_allowed(&ext_cmd, request).is_ok(),
                "owner's accepted outside agent must be allowed on {label}"
            );
        }

        // Collaborator managing their own accounts at their own client stays allowed, while
        // feeding an entry from the owner's Vault or capturing a Wi-Fi password stays refused.
        for (label, request) in [
            ("SetProviderAccountCredential", &set_provider_cred),
            ("RemoveProviderAccountProfile", &remove_provider_profile),
            (
                "DeleteProviderAccountProfileData",
                &delete_provider_profile_data,
            ),
            ("StartProviderLogin", &start_provider_login),
            ("SendProviderLoginInput", &send_provider_login_input),
            ("LogoutProvider", &logout_provider),
            ("StartAppOAuth", &start_app_oauth),
            ("GrantAppAccount", &grant_app_account),
            ("RevokeAppAccount", &revoke_app_account),
            ("DeleteProject", &delete_project),
        ] {
            let guest_terminal = terminal_command("guest-user-1", request);
            assert!(
                state
                    .ensure_vault_change_allowed(&guest_terminal, request)
                    .is_ok(),
                "collaborator at their own client must stay allowed through the Vault gate on {label}"
            );
        }
        for (label, request) in [
            ("SendProviderLoginVaultEntry", &send_login_vault),
            ("Device::Wifi::Connect(request_password)", &wifi_capture),
        ] {
            let guest_terminal = terminal_command("guest-user-1", request);
            assert!(
                state
                    .ensure_vault_change_allowed(&guest_terminal, request)
                    .is_err(),
                "collaborator must be refused on {label}"
            );
        }

        // Exception #2 & Who::Owner: Reveal and CopyVaultEntryToKernel stay owner-direct (or Host)
        // only — refusing outside agents, owner agents, and connection_class == None.
        for (label, request) in [
            (
                "OwnerVault::Reveal",
                LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Reveal {
                    id: "entry-1".into(),
                }),
            ),
            (
                "CopyVaultEntryToKernel",
                LocalDaemonRequest::CopyVaultEntryToKernel(CopyVaultEntryToKernelRequest {
                    credential_id: "entry-1".into(),
                    target_credential_id: None,
                    target_kernel_id: "peer-1".into(),
                    target_key_thumbprint: "thumbprint-1".into(),
                    replace: false,
                }),
            ),
        ] {
            let term_cmd = terminal_command(DEFAULT_LOCAL_USER_ID, &request);
            assert!(
                state
                    .ensure_vault_change_allowed(&term_cmd, &request)
                    .is_ok(),
                "owner's direct client must be allowed on {label}"
            );
            let none_cmd = unclassified_command(&request);
            assert!(
                state
                    .ensure_vault_change_allowed(&none_cmd, &request)
                    .is_err(),
                "connection_class == None must be refused on {label}"
            );
            let ext_cmd =
                external_agent_command(&f.owner_external_grant, DEFAULT_LOCAL_USER_ID, &request);
            assert!(
                state
                    .ensure_vault_change_allowed(&ext_cmd, &request)
                    .is_err(),
                "accepted outside agent must stay refused on {label}"
            );
            let owner_agent_cmd =
                owner_reach_command(&f.owner_agent_run_id, &f.owner_agent_id, &request);
            assert!(
                state
                    .ensure_vault_change_allowed(&owner_agent_cmd, &request)
                    .is_err(),
                "owner's agent must stay refused on {label}"
            );
        }

        // RED: once a guest wrote in the turn, every Vault/account/sign-in write is refused with
        // the shared sentence from owner_consent.rs.
        mark_guest_wrote_in_turn(&f);
        for (label, request) in &requests {
            let cmd = owner_reach_command(&f.owner_agent_run_id, &f.owner_agent_id, request);
            let err = state
                .ensure_vault_change_allowed(&cmd, request)
                .expect_err(&format!("guest-written turn must be refused on {label}"));
            assert!(
                err.to_string().contains("A guest asked for this"),
                "expected shared guest refusal sentence on {label}, got: {err}"
            );
        }

        // Non-mutating / cancel-only requests stay unguarded even during a guest-written turn.
        for (label, request) in [
            (
                "RefreshProviderAccountProfile",
                LocalDaemonRequest::RefreshProviderAccountProfile(
                    RefreshProviderAccountProfileRequest {
                        provider: "opencode".into(),
                        account_profile: "default".into(),
                    },
                ),
            ),
            (
                "CancelProviderLogin",
                LocalDaemonRequest::CancelProviderLogin(CancelProviderLoginRequest {
                    login_id: "login-1".into(),
                }),
            ),
            (
                "CancelAppOAuth",
                LocalDaemonRequest::CancelAppOAuth(CancelAppOAuthRequest {
                    flow_id: "flow-1".into(),
                }),
            ),
        ] {
            let cmd = owner_reach_command(&f.owner_agent_run_id, &f.owner_agent_id, &request);
            assert!(
                state.ensure_vault_change_allowed(&cmd, &request).is_ok(),
                "harmless request {label} must stay unguarded even in a guest-written turn"
            );
        }
    });
}

/// Real-entrypoint proof for why the owner-only rule holds: a Room collaborator's relay client
/// cannot reach provider-account, sign-in/out, App-account, or project-deletion requests at all
/// (`authorize_relay_collaborator_request` refuses them outside a Room).
#[test]
fn collaborator_client_is_refused_outside_a_room_for_account_and_project_requests() {
    run_async("vault-collaborator-client-gate", async {
        let f = setup("vault_collaborator_client_gate").await;
        let requests = [
            (
                "SetProviderAccountCredential",
                LocalDaemonRequest::SetProviderAccountCredential(
                    SetProviderAccountCredentialRequest {
                        session_id: None,
                        agent_id: None,
                        provider: "opencode".into(),
                        account_profile: "default".into(),
                        value: "dummy-token".into(),
                        run: false,
                        overwrite: true,
                    },
                ),
            ),
            (
                "LogoutProvider",
                LocalDaemonRequest::LogoutProvider(LogoutProviderRequest {
                    provider: "opencode".into(),
                    account_profile: "default".into(),
                    end_everywhere: false,
                }),
            ),
            (
                "GrantAppAccount",
                LocalDaemonRequest::GrantAppAccount(GrantAppAccountRequest {
                    installation_id: "com.chariox.mail".into(),
                    account: "work".into(),
                    credential: "mail".into(),
                    vault_credential_id: "example_api_token".into(),
                    allow: chariox_app_package::RouteSafety::Write,
                    auth_kind: None,
                    tcp_endpoints: vec![],
                }),
            ),
            (
                "DeleteProject",
                LocalDaemonRequest::DeleteProject(DeleteProjectRequest {
                    project_id: "project-1".into(),
                }),
            ),
        ];

        for (label, request) in requests {
            let cmd = remote_command_for_request(&request, Some("guest-user-1"));
            let gate_err = f
                .router
                .authorize_relay_collaborator_request(&cmd, &request)
                .expect_err(&format!(
                    "collaborator client must be refused at relay collaborator gate on {label}"
                ));
            assert!(
                gate_err
                    .to_string()
                    .contains("use this kernel outside a room"),
                "expected relay collaborator gate refusal on {label}, got: {gate_err}"
            );
            assert!(
                f.router.dispatch(cmd, request).await.is_err(),
                "collaborator client must also be refused by dispatch on {label}"
            );
        }
    });
}

/// Real-entrypoint proof for why the owner-only rule holds: a collaborator's own agent is refused
/// on both of its paths — `chariox_kernel_request` (by `reach_caller`) for account/project
/// requests, and the Room command `provider accounts remove` (by `meta_command_request`).
#[test]
fn collaborator_agent_is_refused_on_kernel_request_and_room_command() {
    run_async("vault-collaborator-agent-gate", async {
        let f = setup("vault_collaborator_agent_gate").await;
        let collab_token = {
            let mut locked = f.app.lock().await;
            let mut agent = crate::agent::AgentInstance::new(
                "collab-agent-1",
                "collab-agent",
                &f.room_id,
                None,
                "dev-stub",
                None,
                None,
                None,
                crate::agent::GridPosition::new(1, 0, 1, 1),
            );
            agent.set_owner_user_id("guest-user-1");
            let agent_id = agent.id().to_string();
            locked.agents_mut().restore_agent(agent);
            let run = launch_test_provider(
                &mut locked,
                &f.room_id,
                &agent_id,
                "dev-stub",
                "dev-stub",
                "model",
            );
            run.runtime_mcp_auth_token().unwrap().to_string()
        };

        let kernel_requests = [
            (
                "SetProviderAccountCredential",
                LocalDaemonRequest::SetProviderAccountCredential(
                    SetProviderAccountCredentialRequest {
                        session_id: None,
                        agent_id: None,
                        provider: "opencode".into(),
                        account_profile: "default".into(),
                        value: "dummy-token".into(),
                        run: false,
                        overwrite: true,
                    },
                ),
            ),
            (
                "LogoutProvider",
                LocalDaemonRequest::LogoutProvider(LogoutProviderRequest {
                    provider: "opencode".into(),
                    account_profile: "default".into(),
                    end_everywhere: false,
                }),
            ),
            (
                "GrantAppAccount",
                LocalDaemonRequest::GrantAppAccount(GrantAppAccountRequest {
                    installation_id: "com.chariox.mail".into(),
                    account: "work".into(),
                    credential: "mail".into(),
                    vault_credential_id: "example_api_token".into(),
                    allow: chariox_app_package::RouteSafety::Write,
                    auth_kind: None,
                    tcp_endpoints: vec![],
                }),
            ),
            (
                "DeleteProject",
                LocalDaemonRequest::DeleteProject(DeleteProjectRequest {
                    project_id: "project-1".into(),
                }),
            ),
        ];
        for (label, request) in kernel_requests {
            let err = f
                .router
                .dispatch_authenticated_runtime_tool_call(
                    &collab_token,
                    "chariox_kernel_request",
                    serde_json::json!({ "request": serde_json::to_value(&request).unwrap() }),
                )
                .await
                .expect_err(&format!(
                    "collaborator's agent must be refused via chariox_kernel_request on {label}"
                ));
            assert!(
                err.to_string()
                    .contains("only agents of this kernel's owner"),
                "expected reach_caller refusal on {label}, got: {err}"
            );
        }

        let room_cmd_outcome = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                &collab_token,
                crate::transport::runtime_tools::META_RUN_COMMAND_TOOL,
                serde_json::json!({
                    "command": "provider accounts remove opencode default"
                }),
            )
            .await;
        let refusal_text = match room_cmd_outcome {
            Ok(result) => {
                assert!(
                    !result.ok,
                    "collaborator's agent must not remove provider accounts via room command: {:?}",
                    result.payload
                );
                result.payload.to_string()
            }
            Err(error) => error.to_string(),
        };
        assert!(
            refusal_text.contains("Use an agent with the owner's kernel access"),
            "expected room command refusal for collaborator agent, got: {refusal_text}"
        );
    });
}

/// Locking the Vault is protective, not a Vault change: an Assistant's `LockCredentialVault`
/// keeps working even during a guest-written turn, while an ordinary agent or guest is refused.
#[test]
fn vault_router_allows_assistant_lock_in_guest_written_turn() {
    run_async("vault-assistant-lock-guest-turn", async {
        let f = setup("vault_assistant_lock_guest_turn").await;
        let state = f.router.runtime_state();
        let lock = LocalDaemonRequest::LockCredentialVault(LockCredentialVaultRequest);

        // Before the Room is an Assistant Room, an ordinary agent is refused.
        let ordinary_cmd = assistant_reach_command(&f.owner_agent_run_id, &lock);
        assert!(
            state
                .ensure_vault_change_allowed(&ordinary_cmd, &lock)
                .is_err(),
            "ordinary non-Assistant agent must not lock the Vault"
        );

        // Mark the Room as an Assistant Room, then let a guest write in its turn.
        {
            let locked = f.app.lock().await;
            let mut session = locked.sessions().get_session(&f.room_id).unwrap();
            session.set_assistant(Some(SessionAssistant::new("Assistant".into())));
            locked.sessions_mut().restore_session(session);
        }
        mark_guest_wrote_in_turn(&f);

        let assistant_cmd = assistant_reach_command(&f.owner_agent_run_id, &lock);
        assert!(
            state
                .ensure_vault_change_allowed(&assistant_cmd, &lock)
                .is_ok(),
            "owner's Assistant must still be allowed to lock the Vault during a guest-written turn"
        );
        let guest_cmd = guest_agent_command(&lock);
        assert!(
            state
                .ensure_vault_change_allowed(&guest_cmd, &lock)
                .is_err(),
            "a guest's own agent must stay refused on LockCredentialVault"
        );
    });
}

/// A background job started during a guest-written turn keeps that guest mark even after its
/// agent moves on to a new turn written by the owner: the agent itself may store an entry, while
/// its guest-started job (`caller.background_work`) is refused.
#[test]
fn vault_router_refuses_guest_job_even_while_agent_works_on_owners_words() {
    run_async("vault-guest-job-while-owner-works", async {
        let f = setup("vault_guest_job_while_owner_works").await;
        let state = f.router.runtime_state();

        mark_guest_wrote_in_turn(&f);
        let open_req = LocalDaemonRequest::RunCommand(RunCommandRequest {
            target: CommandTarget::RoomWorkspace {
                session_id: f.room_id.clone(),
            },
            acting_agent: None,
            operation: RunCommandOperation::ExecOpenJob {
                command: vec!["/bin/sleep".into(), "60".into()],
                needs: crate::local::JobNeeds::default(),
            },
        });
        let guest_turn_cmd =
            owner_reach_command(&f.owner_agent_run_id, &f.owner_agent_id, &open_req);
        let for_a_guest = state.job_acts_for_a_guest(&guest_turn_cmd);
        assert_eq!(for_a_guest, Some(true), "guest turn marks job for_a_guest");
        let opened = state
            .run_command_for_client(
                &guest_turn_cmd.caller,
                for_a_guest,
                match open_req {
                    LocalDaemonRequest::RunCommand(req) => req,
                    _ => unreachable!(),
                },
            )
            .await
            .expect("guest-turn background job opens");
        let exec_id = match opened {
            LocalDaemonResponse::RunCommand {
                result: RunCommandResult::ExecOpened { exec_id },
            } => exec_id,
            other => panic!("expected ExecOpened, got {other:?}"),
        };

        // End the guest turn and start a fresh turn written by the owner.
        state
            .owned
            .complete_local_prompt_without_advance(&f.room_id, &f.owner_agent_id, None)
            .expect("guest turn completes");
        let session = state
            .owned
            .session_store
            .get_session(&f.room_id)
            .expect("room exists");
        state
            .owned
            .prompt_state_owner
            .submit_prompt_of_stopped_start(
                &session,
                crate::session::PromptQueueItem::new(
                    "owner-turn-after-guest-job",
                    "owner-terminal-attachment",
                    &f.owner_agent_id,
                    "store my key",
                    crate::session::PromptStatus::Running,
                ),
            )
            .expect("owner turn starts");
        state
            .note_someone_writes(
                &f.room_id,
                &f.owner_agent_id,
                Ok((PromptWriter::Person, None)),
            )
            .expect("owner turn accepts person writer");

        let store_req = LocalDaemonRequest::SetCredentialSecret(SetCredentialSecretRequest {
            session_id: Some(f.room_id.clone()),
            agent_id: Some(f.owner_agent_id.clone()),
            key: "EXAMPLE_KEY".into(),
            value: "dummy-value".into(),
        });
        let agent_cmd = owner_reach_command(&f.owner_agent_run_id, &f.owner_agent_id, &store_req);
        assert!(
            state
                .ensure_vault_change_allowed(&agent_cmd, &store_req)
                .is_ok(),
            "the agent itself now works on the owner's words and may store an entry"
        );

        let mut job_cmd = agent_cmd;
        job_cmd.caller.background_work = Some(exec_id.clone());
        let job_err = state
            .ensure_vault_change_allowed(&job_cmd, &store_req)
            .expect_err(
                "guest-started job must be refused even while its agent works for the owner",
            );
        assert!(
            job_err.to_string().contains("A guest asked for this"),
            "expected shared guest refusal sentence for guest job, got: {job_err}"
        );

        let _ = state
            .run_command_for_client(
                &guest_turn_cmd.caller,
                None,
                RunCommandRequest {
                    target: CommandTarget::RoomWorkspace {
                        session_id: f.room_id.clone(),
                    },
                    acting_agent: None,
                    operation: RunCommandOperation::ExecCancel { exec_id },
                },
            )
            .await;
    });
}

/// Local router gate: a guest's own agent and an unverified forwarded caller (unknown origin or
/// peer without `person_asked` / `owners_consent`) are refused with the shared sentence, while the
/// owner's terminal, owner's non-guest agent, accepted outside agent, and verified forwarded owner
/// turn pass.
#[test]
fn vault_router_refuses_guest_owned_agent_and_unverified_forwarded_request() {
    run_async("vault-guest-agent-and-forwarded", async {
        let f = setup("vault_guest_agent_and_forwarded").await;
        let state = f.router.runtime_state();

        let requests: Vec<(&str, LocalDaemonRequest)> = vec![
            (
                "SetCredentialSecret",
                LocalDaemonRequest::SetCredentialSecret(SetCredentialSecretRequest {
                    session_id: Some(f.room_id.clone()),
                    agent_id: Some("guest-agent-1".into()),
                    key: "EXAMPLE_KEY".into(),
                    value: "dummy-value".into(),
                }),
            ),
            (
                "DeleteCredentialSecret",
                LocalDaemonRequest::DeleteCredentialSecret(DeleteCredentialSecretRequest {
                    session_id: Some(f.room_id.clone()),
                    agent_id: Some("guest-agent-1".into()),
                    key: "EXAMPLE_KEY".into(),
                }),
            ),
            (
                "RemoveCredential",
                LocalDaemonRequest::RemoveCredential(RemoveCredentialRequest {
                    id: "example_api_token".into(),
                }),
            ),
            (
                "ImportProjectEnvironmentEntries",
                LocalDaemonRequest::ImportProjectEnvironmentEntries(
                    ImportProjectEnvironmentEntriesRequest {
                        project_id: "project-1".into(),
                        operation_id: "op-2".into(),
                        source_kernel_id: "peer-1".into(),
                        entries: None,
                        checkout_path: None,
                    },
                ),
            ),
        ];

        let set_env_vault_entry =
            LocalDaemonRequest::SetProjectEnvironmentSecret(SetProjectEnvironmentSecretRequest {
                project_id: "project-1".into(),
                name: "API_TOKEN".into(),
                source: ProjectEnvironmentSecretSource::VaultEntry("example_api_token".into()),
            });

        let verified_on_behalf = OnBehalfOf {
            origin_kernel: "verified-remote-kernel".into(),
            origin_name: Some("owner-laptop".into()),
            grant_id: "reach:remote-owner-run".into(),
            harness: "Chariox".into(),
            assistant: false,
            person_asked: true,
            owners_consent: None,
            agent_id: None,
        };
        let verified_autonomous = OnBehalfOf {
            origin_kernel: "verified-remote-kernel".into(),
            origin_name: Some("owner-laptop".into()),
            grant_id: "reach:remote-owner-run".into(),
            harness: "Chariox".into(),
            assistant: false,
            person_asked: false,
            owners_consent: Some(true),
            agent_id: None,
        };
        for (label, request) in &requests {
            let term_cmd = terminal_command(DEFAULT_LOCAL_USER_ID, request);
            assert!(
                state
                    .ensure_vault_change_allowed(&term_cmd, request)
                    .is_ok(),
                "owner's direct client must pass on {label}"
            );
            let owner_agent_cmd =
                owner_reach_command(&f.owner_agent_run_id, &f.owner_agent_id, request);
            assert!(
                state
                    .ensure_vault_change_allowed(&owner_agent_cmd, request)
                    .is_ok(),
                "owner's agent on an owner turn must pass on {label}"
            );
            let ext_cmd =
                external_agent_command(&f.owner_external_grant, DEFAULT_LOCAL_USER_ID, request);
            assert!(
                state.ensure_vault_change_allowed(&ext_cmd, request).is_ok(),
                "owner's accepted outside agent must pass on {label}"
            );
            let verified_fwd_cmd = forwarded_command(&verified_on_behalf, request, None);
            assert!(
                state
                    .ensure_vault_change_allowed(&verified_fwd_cmd, request)
                    .is_ok(),
                "verified owner-asked forwarded turn must pass on {label}"
            );
            let verified_auto_cmd = forwarded_command(&verified_autonomous, request, None);
            assert!(
                state
                    .ensure_vault_change_allowed(&verified_auto_cmd, request)
                    .is_ok(),
                "verified autonomous owner forwarded turn must pass on {label}"
            );
        }

        let unverified_on_behalf = OnBehalfOf {
            origin_kernel: "unknown-remote-kernel".into(),
            origin_name: Some("unknown-machine".into()),
            grant_id: "reach:remote-run-1".into(),
            harness: "Chariox".into(),
            assistant: true,
            person_asked: false,
            owners_consent: None,
            agent_id: None,
        };
        let forwarded_guest = OnBehalfOf {
            origin_kernel: "verified-remote-kernel".into(),
            origin_name: Some("owner-laptop".into()),
            grant_id: "reach:remote-guest-run".into(),
            harness: "Chariox".into(),
            assistant: true,
            person_asked: false,
            owners_consent: Some(false),
            agent_id: None,
        };
        for (label, request) in &requests {
            let guest_cmd = guest_agent_command(request);
            let guest_err = state
                .ensure_vault_change_allowed(&guest_cmd, request)
                .expect_err(&format!("guest-owned agent must be refused on {label}"));
            assert!(
                guest_err.to_string().contains("A guest asked for this"),
                "expected shared guest sentence on {label}, got: {guest_err}"
            );

            let fwd_guest_err = state
                .ensure_vault_change_allowed(
                    &forwarded_command(&forwarded_guest, request, None),
                    request,
                )
                .expect_err(&format!("forwarded guest turn must be refused on {label}"));
            assert!(
                fwd_guest_err.to_string().contains("A guest asked for this"),
                "expected shared guest sentence on forwarded guest {label}, got: {fwd_guest_err}"
            );

            let fwd_cmd = forwarded_command(
                &unverified_on_behalf,
                request,
                Some("Assistant (remote-agent)"),
            );
            let err = state
                .ensure_vault_change_allowed(&fwd_cmd, request)
                .expect_err(&format!(
                    "unverified forwarded request must be refused on {label}"
                ));
            assert_eq!(
                err.to_string(),
                "This computer cannot tell who asked for this on the other computer: update the other computer first, or do it here directly."
            );
        }

        // `SetProjectEnvironmentSecret(VaultEntry)` is the owner's and their agents': guest and
        // unverified forwarded callers get the shared consent refusal sentence.
        let owner_env_term = terminal_command(DEFAULT_LOCAL_USER_ID, &set_env_vault_entry);
        assert!(
            state
                .ensure_vault_change_allowed(&owner_env_term, &set_env_vault_entry)
                .is_ok(),
            "owner's direct client must pass on SetProjectEnvironmentSecret(VaultEntry)"
        );
        let owner_agent_env = owner_reach_command(
            &f.owner_agent_run_id,
            &f.owner_agent_id,
            &set_env_vault_entry,
        );
        assert!(
            state
                .ensure_vault_change_allowed(&owner_agent_env, &set_env_vault_entry)
                .is_ok(),
            "owner's agent must pass on SetProjectEnvironmentSecret(VaultEntry)"
        );
        let guest_env_err = state
            .ensure_vault_change_allowed(
                &guest_agent_command(&set_env_vault_entry),
                &set_env_vault_entry,
            )
            .expect_err("guest agent must be refused on SetProjectEnvironmentSecret(VaultEntry)");
        assert!(
            guest_env_err.to_string().contains("A guest asked for this"),
            "{guest_env_err}"
        );
        let unverified_env_err = state
            .ensure_vault_change_allowed(
                &forwarded_command(
                    &unverified_on_behalf,
                    &set_env_vault_entry,
                    Some("Assistant (remote-agent)"),
                ),
                &set_env_vault_entry,
            )
            .expect_err(
                "unverified forwarded Assistant must be refused on SetProjectEnvironmentSecret(VaultEntry)",
            );
        assert_eq!(
            unverified_env_err.to_string(),
            "This computer cannot tell who asked for this on the other computer: update the other computer first, or do it here directly."
        );
    });
}

/// MCP Vault management & secret storage tools (`credential.rs`), both local and for a borrowed
/// (forwarded home) agent:
/// - In a guest-written turn, asking the owner to unlock (`popup`, `extend`, `extend_60m`, `lock`)
///   keeps working as before, because unlocking is part of USING an entry.
/// - In the same guest-written turn, `change_passphrase` and `request_credential_secret` are
///   refused with the shared sentence.
/// - In an owner turn, `change_passphrase` succeeds and `request_credential_secret` passes consent.
#[test]
fn vault_mcp_manage_vault_allows_unlock_popup_and_refuses_change_passphrase_on_guest_turn() {
    crate::test_support::isolated_env_test!();
    run_async("vault-mcp-manage-vault-consent", async {
        let f = setup("vault_mcp_manage_vault_consent").await;
        std::env::set_var("CHARIOX_HOME", f._home.path());
        std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
        let state = f.router.runtime_state();
        let run = state
            .owned
            .provider_store
            .get_run(&f.owner_agent_run_id)
            .expect("owner provider run exists");
        let context = bind_remote_worker(&f).await;

        // Owner turn: `change_passphrase` works and `request_credential_secret` passes consent.
        state
            .dispatch_credential_runtime_tool_call(
                &run,
                MANAGE_CREDENTIAL_VAULT_TOOL,
                serde_json::json!({ "action": "change_passphrase" }),
            )
            .await
            .expect("local change_passphrase must pass on an owner turn");
        state
            .dispatch_forwarded_home_credential_tool_call(
                context.clone(),
                MANAGE_CREDENTIAL_VAULT_TOOL.into(),
                serde_json::json!({ "action": "change_passphrase" }),
            )
            .await
            .expect("forwarded change_passphrase must pass on an owner turn");
        let owner_req_err = state
            .dispatch_credential_runtime_tool_call(
                &run,
                REQUEST_CREDENTIAL_SECRET_TOOL,
                serde_json::json!({}),
            )
            .await
            .expect_err("empty arguments fail after passing owner consent");
        assert!(
            owner_req_err.to_string().contains("invalid tool arguments"),
            "owner turn must pass consent on local request_credential_secret, got: {owner_req_err}"
        );
        let owner_fwd_req_err = state
            .dispatch_forwarded_home_credential_tool_call(
                context.clone(),
                REQUEST_CREDENTIAL_SECRET_TOOL.into(),
                serde_json::json!({}),
            )
            .await
            .expect_err("empty arguments fail after passing owner consent");
        assert!(
            owner_fwd_req_err
                .to_string()
                .contains("invalid tool arguments"),
            "owner turn must pass consent on forwarded request_credential_secret, got: {owner_fwd_req_err}"
        );

        // Guest-written turn: `popup` (unlock card) stays allowed locally and for a borrowed agent,
        // while `change_passphrase` and `request_credential_secret` are refused.
        mark_guest_wrote_in_turn(&f);

        for action in ["popup", "extend", "extend_60m"] {
            assert!(
                state
                    .dispatch_credential_runtime_tool_call(
                        &run,
                        MANAGE_CREDENTIAL_VAULT_TOOL,
                        serde_json::json!({ "action": action }),
                    )
                    .await
                    .is_ok(),
                "local manage_credential_vault({action}) must stay open during a guest-written turn"
            );
            assert!(
                state
                    .dispatch_forwarded_home_credential_tool_call(
                        context.clone(),
                        MANAGE_CREDENTIAL_VAULT_TOOL.into(),
                        serde_json::json!({ "action": action }),
                    )
                    .await
                    .is_ok(),
                "forwarded manage_credential_vault({action}) must stay open during a guest-written turn"
            );
        }

        let local_change_err = state
            .dispatch_credential_runtime_tool_call(
                &run,
                MANAGE_CREDENTIAL_VAULT_TOOL,
                serde_json::json!({ "action": "change_passphrase" }),
            )
            .await
            .expect_err("local change_passphrase must be refused on a guest-written turn");
        assert!(
            local_change_err
                .to_string()
                .contains("A guest asked for this"),
            "{local_change_err}"
        );

        let fwd_change_err = state
            .dispatch_forwarded_home_credential_tool_call(
                context.clone(),
                MANAGE_CREDENTIAL_VAULT_TOOL.into(),
                serde_json::json!({ "action": "change_passphrase" }),
            )
            .await
            .expect_err("forwarded change_passphrase must be refused on a guest-written turn");
        assert!(
            fwd_change_err
                .to_string()
                .contains("A guest asked for this"),
            "{fwd_change_err}"
        );

        let local_req_err = state
            .dispatch_credential_runtime_tool_call(
                &run,
                REQUEST_CREDENTIAL_SECRET_TOOL,
                serde_json::json!({}),
            )
            .await
            .expect_err("local request_credential_secret must be refused on a guest-written turn");
        assert!(
            local_req_err.to_string().contains("A guest asked for this"),
            "{local_req_err}"
        );

        let fwd_req_err = state
            .dispatch_forwarded_home_credential_tool_call(
                context,
                REQUEST_CREDENTIAL_SECRET_TOOL.into(),
                serde_json::json!({}),
            )
            .await
            .expect_err(
                "forwarded request_credential_secret must be refused on a guest-written turn",
            );
        assert!(
            fwd_req_err.to_string().contains("A guest asked for this"),
            "{fwd_req_err}"
        );
    });
}

/// MCP Vault tools (decision: only CHANGING the Vault is refused; USING an entry stays as today):
/// - In a guest-written turn, `vault_agent_context` (used by `kernel_browser_fill_field`,
///   `http_request_with_credential`, and `ENVIRONMENT_READ`) STILL succeeds.
/// - In the same guest-written turn, Vault-changing tools (`vault_generate`, `vault_remove_capture`,
///   `vault_copy_for_use`, `vault_capture_command`, `vault_capture_file`,
///   `vault_uses_for_provider_run`) are all refused with the shared sentence.
#[test]
fn vault_mcp_changes_refuse_guest_written_turn_while_using_entries_still_works() {
    run_async("vault-mcp-changes-vs-uses", async {
        let f = setup("vault_mcp_changes_vs_uses").await;
        let state = f.router.runtime_state();
        let run = state
            .owned
            .provider_store
            .get_run(&f.owner_agent_run_id)
            .expect("owner provider run exists");

        // Owner turn: remove reaches Vault lookup (not refused by consent).
        let owner_remove_err = state
            .vault_remove_capture(
                &f.owner_agent_token,
                serde_json::json!({ "credential_id": "missing-entry-id" }),
            )
            .await
            .expect_err("missing entry should return not-found after passing consent");
        assert!(
            owner_remove_err.to_string().contains("no Vault entry"),
            "owner turn must pass consent and reach Vault lookup, got: {owner_remove_err}"
        );

        mark_guest_wrote_in_turn(&f);

        // USING stays allowed during a guest-written turn.
        assert!(
            state.vault_agent_context(&f.owner_agent_token).is_ok(),
            "using an existing Vault entry (fill / stored-key request / read) must stay open during a guest-written turn"
        );

        // CHANGING is refused across every Vault-changing MCP operation.
        let gen_err = state
            .vault_generate(
                &f.owner_agent_token,
                serde_json::json!({
                    "request_id": "req-guest-1",
                    "origin": "https://api.example.test"
                }),
            )
            .await
            .expect_err("vault_generate must refuse a guest-written turn");
        assert!(
            gen_err.to_string().contains("A guest asked for this"),
            "{gen_err}"
        );

        let remove_err = state
            .vault_remove_capture(
                &f.owner_agent_token,
                serde_json::json!({ "credential_id": "missing-entry-id" }),
            )
            .await
            .expect_err("vault_remove_capture must refuse a guest-written turn");
        assert!(
            remove_err.to_string().contains("A guest asked for this"),
            "{remove_err}"
        );

        let copy_err = state
            .vault_copy_for_use(
                &f.owner_agent_token,
                serde_json::json!({
                    "from": "entry-1",
                    "request_id": "req-copy-1",
                    "use_binding": {
                        "target": {
                            "kind": "command_environment",
                            "name": "EXAMPLE_SECRET",
                            "origin": "https://api.example.test"
                        }
                    }
                }),
            )
            .await
            .expect_err("vault_copy_for_use must refuse a guest-written turn");
        assert!(
            copy_err.to_string().contains("A guest asked for this"),
            "{copy_err}"
        );

        let capture_err = state
            .vault_capture_command(
                &f.owner_agent_token,
                serde_json::json!({
                    "request_id": "req-cap-1",
                    "host": "api.example.test",
                    "argv": ["true"],
                    "use_binding": {
                        "target": {
                            "kind": "command_environment",
                            "name": "EXAMPLE_SECRET",
                            "origin": "https://api.example.test"
                        }
                    }
                }),
            )
            .await
            .expect_err("vault_capture_command must refuse a guest-written turn");
        assert!(
            capture_err.to_string().contains("A guest asked for this"),
            "{capture_err}"
        );

        let capture_file_err = state
            .vault_capture_file(
                &f.owner_agent_token,
                serde_json::json!({
                    "request_id": "req-file-1",
                    "path": "secret.txt",
                    "host": "api.example.test",
                    "use_binding": {
                        "target": {
                            "kind": "command_environment",
                            "name": "EXAMPLE_SECRET",
                            "origin": "https://api.example.test"
                        }
                    }
                }),
            )
            .await
            .expect_err("vault_capture_file must refuse a guest-written turn");
        assert!(
            capture_file_err
                .to_string()
                .contains("A guest asked for this"),
            "{capture_file_err}"
        );

        let uses_err = state
            .vault_uses_for_provider_run(
                &run,
                serde_json::json!({
                    "action": "add",
                    "credential_id": "entry-1",
                    "target": {
                        "kind": "command_environment",
                        "name": "EXAMPLE_SECRET",
                        "origin": "https://api.example.test"
                    }
                }),
            )
            .await
            .expect_err("vault_uses_for_provider_run must refuse a guest-written turn");
        assert!(
            uses_err.to_string().contains("A guest asked for this"),
            "{uses_err}"
        );
    });
}

/// Forwarded leased-worker Vault tools (`dispatch_forwarded_home_vault_tool_call` and
/// `handle_forwarded_home_vault_capture` via `home_vault_actor`):
/// - Owner turn on the home Room passes consent and reaches Vault lookup.
/// - Guest-written turn on the home Room is refused with the shared sentence.
#[test]
fn vault_forwarded_home_actor_refuses_guest_written_turn() {
    run_async("vault-forwarded-home-actor", async {
        let f = setup("vault_forwarded_home_actor").await;
        let state = f.router.runtime_state();
        let context = bind_remote_worker(&f).await;

        let owner_remove_err = state
            .dispatch_forwarded_home_vault_tool_call(
                context.clone(),
                crate::runtime::state::vault_command::VAULT_REMOVE_CAPTURE.into(),
                serde_json::json!({ "credential_id": "missing-entry-id" }),
            )
            .await
            .expect_err("missing entry should return not-found after passing consent");
        assert!(
            owner_remove_err.to_string().contains("no Vault entry"),
            "owner turn must pass consent and reach Vault lookup, got: {owner_remove_err}"
        );

        mark_guest_wrote_in_turn(&f);

        let tool_err = state
            .dispatch_forwarded_home_vault_tool_call(
                context.clone(),
                crate::runtime::state::vault_generate::VAULT_GENERATE.into(),
                serde_json::json!({
                    "request_id": "req-fwd-1",
                    "origin": "https://api.example.test"
                }),
            )
            .await
            .expect_err("forwarded home Vault generate must refuse a guest-written turn");
        assert!(
            tool_err.to_string().contains("A guest asked for this"),
            "{tool_err}"
        );

        let capture_err = match state
            .handle_forwarded_home_vault_capture(
                context,
                HomeVaultCapture::Prepare {
                    request_id: "req-cap-1".into(),
                    host: "api.example.test".into(),
                    use_binding: VaultUseBinding {
                        target: VaultUseTarget::CommandEnvironment {
                            name: "EXAMPLE_SECRET".into(),
                            origin: "https://api.example.test".into(),
                        },
                        extra_targets: vec![],
                        value_kind: VaultValueKind::Secret,
                    },
                    env_uses: vec![],
                },
            )
            .await
        {
            Err(err) => err,
            Ok(_) => panic!("forwarded home Vault capture must refuse a guest-written turn"),
        };
        assert!(
            capture_err.to_string().contains("A guest asked for this"),
            "{capture_err}"
        );
    });
}

/// `RequestVaultSecret` stores a new Vault entry:
/// - Owner's accepted external grant passes consent (proceeding past the consent gate to label
///   validation when label is empty).
/// - A guest's external agent command is refused at the consent gate before touching the Vault.
#[test]
fn vault_request_vault_secret_refuses_guest_grant_and_allows_owner_grant() {
    run_async("vault-request-vault-secret", async {
        let f = setup("vault_request_vault_secret").await;
        let req = LocalDaemonRequest::RequestVaultSecret(RequestVaultSecretRequest {
            credential_id: "example_token".into(),
            label: String::new(),
            hosts: vec!["api.example.test".into()],
            overwrite: false,
        });

        let owner_cmd =
            external_agent_command(&f.owner_external_grant, DEFAULT_LOCAL_USER_ID, &req);
        let owner_err = f
            .router
            .dispatch(owner_cmd, req.clone())
            .await
            .expect_err("empty label fails after passing owner consent");
        assert!(
            !owner_err.to_string().contains("A guest asked for this")
                && !owner_err.to_string().contains("vault_change_owner_only"),
            "owner's external grant must pass consent and reach input validation, got: {owner_err}"
        );

        let guest_cmd = external_agent_command(&f.owner_external_grant, "guest-user-1", &req);
        let guest_err = f
            .router
            .dispatch(guest_cmd, req)
            .await
            .expect_err("guest caller must be refused on RequestVaultSecret");
        assert!(
            guest_err.to_string().contains("A guest asked for this"),
            "expected shared guest refusal sentence on RequestVaultSecret, got: {guest_err}"
        );
    });
}
