use super::*;
use crate::account_profile::ProviderAccountContextTransfer;
use crate::config::PersistedCloudRelayProfile;
use crate::local::{LocalDaemonRequest, ProviderAccountTransferProfile};
use crate::runtime::command::{KernelCallerKind, KernelCommandSource};
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Fixture {
    root: PathBuf,
    profiles: ProviderAccountProfileRegistry,
    config: DaemonConfig,
    request: PreflightProviderAccountPortabilityRequest,
}
impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("chariox-portability-{}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let profiles = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        let profile = profiles
            .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, "codex", "Synthetic")
            .unwrap();
        let environment = profiles
            .resolve_environment(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
            )
            .unwrap();
        fs::write(
            Path::new(&environment["CODEX_HOME"]).join("auth.json"),
            br#"{"token":"synthetic-portability-only"}"#,
        )
        .unwrap();
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            user_id: "owner".into(),
            realm_id: "realm-a".into(),
            kernel_id: Some("kernel-a".into()),
            kernel_credential: Some("synthetic-kernel-credential".into()),
            cloud_session_token: None,
            api_url: "http://127.0.0.1:1".into(),
            ..Default::default()
        });
        let request = PreflightProviderAccountPortabilityRequest {
            provider_accounts: ProviderAccountTransferSelection::Selected {
                accounts: vec![ProviderAccountTransferProfile {
                    provider: "codex".into(),
                    account_profile: profile.profile_id,
                }],
            },
            kernel_context: crate::managed_context::package::ManagedContextKernelSelection::Empty,
            launch_id: None,
        };
        Self {
            root,
            profiles,
            config,
            request,
        }
    }
    fn command(&self) -> KernelCommand {
        KernelCommand::from_local_request(
            "portability",
            None,
            None,
            &LocalDaemonRequest::PreflightProviderAccountPortability(self.request.clone()),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn enrolled_owner_preflight_needs_no_human_token_and_returns_no_material() {
    let fixture = Fixture::new();
    let mut command = fixture.command();
    let carries_vault_login = check_preflight(
        &fixture.config,
        &fixture.profiles,
        &command,
        &fixture.request,
    )
    .unwrap();
    assert!(!carries_vault_login, "a file login needs no Vault");
    command.source = KernelCommandSource::RelayClient;
    command.caller.caller_kind = KernelCallerKind::RemoteClient;
    command.caller.user_id = Some("owner".into());
    command.caller.realm_id = Some("realm-a".into());
    assert!(check_preflight(
        &fixture.config,
        &fixture.profiles,
        &command,
        &fixture.request
    )
    .is_ok());
    command.caller.realm_id = Some("foreign-realm".into());
    assert!(check_preflight(
        &fixture.config,
        &fixture.profiles,
        &command,
        &fixture.request
    )
    .is_err());
    command.caller.realm_id = Some("realm-a".into());
    command.caller.user_id = Some("shared-session-collaborator".into());
    command.session_id = Some("shared-session".into());
    assert!(check_preflight(
        &fixture.config,
        &fixture.profiles,
        &command,
        &fixture.request
    )
    .is_err());
    command.caller.user_id = Some("owner".into());
    command.caller.caller_kind = KernelCallerKind::RemoteKernel;
    assert!(check_preflight(
        &fixture.config,
        &fixture.profiles,
        &command,
        &fixture.request
    )
    .is_err());
}

#[test]
fn preflight_rechecks_portability_and_keeps_export_errors_private() {
    let mut fixture = Fixture::new();
    let command = fixture.command();
    assert!(check_preflight(
        &fixture.config,
        &fixture.profiles,
        &command,
        &fixture.request
    )
    .is_ok());
    let ProviderAccountTransferSelection::Selected { accounts } =
        &mut fixture.request.provider_accounts
    else {
        panic!()
    };
    accounts.push(ProviderAccountTransferProfile {
        provider: "claude".into(),
        account_profile: "missing".into(),
    });
    let failure = check_preflight(
        &fixture.config,
        &fixture.profiles,
        &command,
        &fixture.request,
    )
    .unwrap_err()
    .to_string();
    assert!(failure.contains("cannot be copied as it is"));
    assert!(!failure.contains("synthetic-portability-only"));
    assert!(!failure.contains(&fixture.root.to_string_lossy().to_string()));
    fixture.request.provider_accounts = ProviderAccountTransferSelection::None;
    assert!(check_preflight(
        &fixture.config,
        &fixture.profiles,
        &command,
        &fixture.request
    )
    .is_ok());
}

#[test]
fn vault_backed_login_is_accepted_by_preflight_and_offered_to_context_transfer() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let fixture = Fixture::new();
    let vault = fixture.root.join("vault.enc");
    let mut config = fixture.config.clone();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "test-only-vault-passphrase",
        crate::secret::VaultUnlockLease::Operation,
    )
    .unwrap();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let token_profile = fixture
        .profiles
        .create_managed(owner, "claude", "Vault token")
        .unwrap();
    crate::provider::store_provider_account_credential(
        &config,
        owner,
        "claude",
        &token_profile.profile_id,
        "sk-ant-oat01-TESTONLY-portability-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        false,
    )
    .unwrap();
    let selection = ProviderAccountTransferSelection::Selected {
        accounts: vec![ProviderAccountTransferProfile {
            provider: "claude".into(),
            account_profile: token_profile.profile_id.clone(),
        }],
    };

    let state = |config: &DaemonConfig| {
        let mut profiles = fixture.profiles.list(owner, None).unwrap();
        mark_context_transfer(
            owner,
            &fixture.profiles,
            &config.user_config.credential_vault,
            &mut profiles,
        )
        .unwrap();
        profiles
            .iter()
            .find(|profile| profile.provider == "claude")
            .unwrap()
            .context_transfer
    };
    // A native-only Claude account without a Vault setup token cannot travel.
    let native_only_claude = fixture
        .profiles
        .create_managed(owner, "claude", "Native only")
        .unwrap();
    {
        let mut profiles = fixture.profiles.list(owner, Some("claude")).unwrap();
        mark_context_transfer(
            owner,
            &fixture.profiles,
            &config.user_config.credential_vault,
            &mut profiles,
        )
        .unwrap();
        let native = profiles
            .iter()
            .find(|profile| profile.profile_id == native_only_claude.profile_id)
            .unwrap();
        assert_eq!(
            native.context_transfer,
            ProviderAccountContextTransfer::Unavailable
        );
        let token = profiles
            .iter()
            .find(|profile| profile.profile_id == token_profile.profile_id)
            .unwrap();
        assert_eq!(
            token.context_transfer,
            ProviderAccountContextTransfer::Available
        );
    }
    // Explicitly selecting a native-only Claude account is refused even when .credentials.json exists.
    let native_env = fixture
        .profiles
        .resolve_environment(owner, "claude", &native_only_claude.profile_id)
        .unwrap();
    fs::write(
        Path::new(&native_env["CLAUDE_CONFIG_DIR"]).join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"synthetic-native-only"}}"#,
    )
    .unwrap();
    let native_selection = ProviderAccountTransferSelection::Selected {
        accounts: vec![ProviderAccountTransferProfile {
            provider: "claude".into(),
            account_profile: native_only_claude.profile_id.clone(),
        }],
    };
    let native_err = preflight_selection(&config, &fixture.profiles, owner, &native_selection)
        .unwrap_err()
        .to_string();
    assert!(native_err.contains("no transferable credentials"));
    assert!(native_err.contains("setup token"));
    assert!(!native_err.contains("synthetic-native-only"));
    // A Chariox Vault can be sealed for the new machine: the login is offered and preflight
    // passes, asking the caller to find the Vault open.
    assert_eq!(state(&config), ProviderAccountContextTransfer::Available);
    assert!(preflight_selection(&config, &fixture.profiles, owner, &selection).unwrap());
    // A linked Claude profile pointing at a Vault-backed source also travels as Available.
    fixture
        .profiles
        .update_observation(
            owner,
            "claude",
            &token_profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let linked_receipt = fixture
        .profiles
        .install_account_link(
            owner,
            &crate::provider_account_copy::ProviderAccountCopyBinding {
                operation_id: "link-claude-vault-1".into(),
                provider: "claude".into(),
                source_kernel_id: "kernel-a".into(),
                source_key_thumbprint: "a".repeat(64),
                source_profile_id: token_profile.profile_id.clone(),
                target_kernel_id: "kernel-a".into(),
                target_key_thumbprint: "a".repeat(64),
                replace: false,
            },
        )
        .unwrap();
    assert!(fixture
        .profiles
        .login_is_vault_credential(owner, "claude", &linked_receipt.account_profile)
        .unwrap());
    let linked_selection = ProviderAccountTransferSelection::Selected {
        accounts: vec![ProviderAccountTransferProfile {
            provider: "claude".into(),
            account_profile: linked_receipt.account_profile.clone(),
        }],
    };
    assert!(preflight_selection(&config, &fixture.profiles, owner, &linked_selection).unwrap());
    // A secret kept outside a Chariox Vault cannot be sealed: the state is the preflight's own verdict.
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::ProcessMemory;
    assert_eq!(state(&config), ProviderAccountContextTransfer::Unavailable);
    assert!(preflight_selection(&config, &fixture.profiles, owner, &selection).is_err());
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
}

// Row 582: `all` is every signed-in login the owner holds, every provider and profile, none picked.
#[test]
fn all_is_every_signed_in_login_of_every_provider_in_a_fixed_order() {
    let fixture = Fixture::new();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let sign_in = |provider: &str, profile: &str| {
        fixture
            .profiles
            .update_observation(
                owner,
                provider,
                profile,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
    };
    let codex = fixture
        .profiles
        .list(owner, Some("codex"))
        .unwrap()
        .remove(0);
    let second_codex = fixture
        .profiles
        .create_managed(owner, "codex", "Second")
        .unwrap();
    let claude = fixture
        .profiles
        .create_managed(owner, "claude", "Claude")
        .unwrap();
    let signed_out = fixture
        .profiles
        .create_managed(owner, "opencode", "Signed out")
        .unwrap();
    assert!(
        all_owner_accounts(&fixture.profiles, owner)
            .unwrap()
            .is_empty(),
        "a profile that was never signed in has nothing to move"
    );
    sign_in("codex", &codex.profile_id);
    sign_in("codex", &second_codex.profile_id);
    sign_in("claude", &claude.profile_id);
    // Native-only Claude without a Vault setup token is omitted from `All` and reported by
    // `omitted_claude_accounts`.
    let all: Vec<_> = all_owner_accounts(&fixture.profiles, owner)
        .unwrap()
        .into_iter()
        .map(|account| (account.provider, account.account_profile))
        .collect();
    let mut expected = vec![
        ("codex".to_string(), codex.profile_id.clone()),
        ("codex".to_string(), second_codex.profile_id.clone()),
    ];
    expected.sort();
    assert_eq!(
        all, expected,
        "every portable profile of every signed-in provider, sorted, omitting native-only Claude"
    );
    let omitted = omitted_claude_accounts(&fixture.profiles, owner).unwrap();
    assert_eq!(omitted.len(), 1);
    assert_eq!(omitted[0].profile_id, claude.profile_id);
    assert!(!all
        .iter()
        .any(|(_, profile)| profile == &signed_out.profile_id));
}

#[test]
fn preflight_names_the_login_that_cannot_travel_and_the_one_step() {
    let fixture = Fixture::new();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let codex = fixture
        .profiles
        .list(owner, Some("codex"))
        .unwrap()
        .remove(0);
    fixture
        .profiles
        .update_observation(
            owner,
            "codex",
            &codex.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let named = |profile_id: &str| ProviderAccountTransferSelection::Selected {
        accounts: vec![ProviderAccountTransferProfile {
            provider: "codex".into(),
            account_profile: profile_id.into(),
        }],
    };
    // The fixture's Codex login carries its auth file: it passes and reads no Vault.
    assert!(!preflight_selection(
        &fixture.config,
        &fixture.profiles,
        owner,
        &named(&codex.profile_id)
    )
    .unwrap());
    // A signed-in login with nothing to move is refused by name, never skipped.
    let bare = fixture
        .profiles
        .create_managed(owner, "codex", "Bare")
        .unwrap();
    fixture
        .profiles
        .update_observation(
            owner,
            "codex",
            &bare.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let refusal = preflight_selection(
        &fixture.config,
        &fixture.profiles,
        owner,
        &named(&bare.profile_id),
    )
    .unwrap_err()
    .to_string();
    assert!(
        refusal.contains("cannot be copied as it is") && refusal.contains("Sign in to it again")
    );
    assert!(refusal.contains(&bare.profile_id));
}

#[test]
fn claude_sign_in_leads_to_the_setup_token_only_on_a_rented_machine() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_support::TestWorktree::new("claude-sign-in-order");
    std::env::set_var("CHARIOX_HOME", home.path());
    std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
    let app = std::sync::Arc::new(tokio::sync::Mutex::new(
        crate::app::DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
    ));
    let mut runtime =
        crate::runtime::router::CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let registry = runtime.provider_account_profile_registry().clone();
    let claude = registry.create_managed(owner, "claude", "Work").unwrap();
    registry.create_managed(owner, "codex", "Work").unwrap();
    let observe = |state| {
        registry
            .update_observation(
                owner,
                "claude",
                &claude.profile_id,
                state,
                None,
                None,
                None,
                None,
            )
            .unwrap();
    };
    let preferred = |runtime: &crate::runtime::state::KernelRuntimeState| {
        let mut profiles = registry.list(owner, None).unwrap();
        mark_preferred_login_method(
            owner,
            &registry,
            runtime.runs_on_managed_machine(),
            &mut profiles,
        );
        let of = |provider: &str| {
            profiles
                .iter()
                .find(|profile| profile.provider == provider && profile.label == "Work")
                .unwrap()
                .preferred_login_method
                .clone()
        };
        (of("claude"), of("codex"))
    };
    assert_eq!(
        preferred(&runtime),
        (None, None),
        "the own computer, not signed in: straight to the subscription"
    );
    observe(ProviderAccountAuthState::Authenticated);
    assert_eq!(
        preferred(&runtime),
        (Some("terminal".into()), None),
        "the own computer, signed in: subscription first, the token can be made"
    );
    let mut config = DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::ProcessMemory;
    crate::provider::store_provider_account_credential(
        &config,
        owner,
        "claude",
        &claude.profile_id,
        "sk-ant-oat01-TESTONLY-sign-in-order",
        true,
    )
    .unwrap();
    observe(ProviderAccountAuthState::Expired);
    assert_eq!(
        preferred(&runtime),
        (Some("terminal".into()), None),
        "the own computer with a refused token: the token can be renewed"
    );
    runtime.set_managed_machine_for_test();
    assert_eq!(
        preferred(&runtime),
        (Some("setup_token".into()), None),
        "a managed machine"
    );
}
