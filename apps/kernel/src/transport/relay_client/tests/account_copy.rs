// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08/MP-09/MP-10/MP-11: real source router + authenticated encrypted relay
//! regression drill with synthetic credentials and a fake official CLI.
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::config::{CredentialVaultBackend, PersistedCloudRelayProfile};
use crate::runtime::router::CommandRouter;
use crate::runtime::state::COPY_RETRY_INTERVAL;
use crate::transport::relay_client::peer_direct::PEER_DIRECT_RENEW_INTERVAL;
use chariox_relay::auth::{
    RelayAction, RelayAuthVerifier, RelaySubjectKind, RelayTokenClaims, ScopedTokenVerifier,
};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[path = "account_copy_antigravity.rs"]
mod antigravity;
#[path = "account_copy_codex.rs"]
mod codex;
#[path = "account_copy_opencode.rs"]
mod opencode;
#[path = "account_copy_test_site.rs"]
mod test_site;

struct Environment(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl Drop for Environment {
    fn drop(&mut self) {
        for (name, value) in &self.0 {
            if let Some(value) = value {
                std::env::set_var(name, value);
            } else {
                std::env::remove_var(name);
            }
        }
    }
}
fn config(root: &Path, name: &str) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = format!("account-copy-{name}");
    config.host_machine_id = format!("account-copy-machine-{name}");
    config.user_config_path = root.join(name).join("config.toml");
    config.user_config.state.path = Some(root.join(name).join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join(name).join("history.db").display().to_string());
    config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path =
        root.join(name).join("vault.enc").display().to_string();
    config.relay_token = Some(format!("synthetic-{name}"));
    config.relay_heartbeat_ms = 50;
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        api_url: "https://cloud.invalid".into(),
        user_id: "copy-owner".into(),
        realm_id: "copy-realm".into(),
        kernel_id: Some(config.daemon_id.clone()),
        machine_id: Some(config.host_machine_id.clone()),
        kernel_credential: Some("synthetic-cloud-enrollment".into()),
        kernel_public_key_thumbprint: Some(
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
        ),
        ..Default::default()
    });
    config.with_session_history_root(root.join(name).join("sessions"))
}
fn claim(config: &DaemonConfig) -> RelayTokenClaims {
    RelayTokenClaims {
        issuer: "account-copy-fixture".into(),
        subject: config.daemon_id.clone(),
        subject_kind: RelaySubjectKind::Kernel,
        realm_id: "copy-realm".into(),
        allowed_actions: vec![
            RelayAction::DaemonRegister,
            RelayAction::DaemonHeartbeat,
            RelayAction::ClientMetadataRead,
            RelayAction::PeerRequest,
            RelayAction::PacketRoute,
        ],
        allowed_targets: None,
        issued_at_ms: crate::session::unix_epoch_ms(),
        expires_at_ms: crate::session::unix_epoch_ms() + 3_600_000,
        token_id: config.daemon_id.clone(),
        account_id: None,
        organization_id: None,
        user_id: Some("copy-owner".into()),
        device_id: None,
        machine_id: Some(config.host_machine_id.clone()),
        client_id: None,
        session_id: None,
        public_key_thumbprint: Some(crate::runtime::terminal_pairings::public_key_thumbprint(
            &config.relay_public_key,
        )),
        entitlements_version: None,
    }
}
async fn wait_for_copy_peer(registry: Arc<RwLock<chariox_relay::server::RelayRegistry>>, id: &str) {
    for _ in 0..200 {
        if registry
            .read()
            .await
            .daemon_in_realm("copy-realm", id)
            .is_some()
        {
            return;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("account-copy peer did not register in its enrolled realm");
}
/// The relay lists a kernel a moment before that kernel knows it is connected. Only then does it search other machines.
async fn wait_until_connected(state: &RwLock<crate::transport::relay_client::RelayClientState>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !state.read().await.connected() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the kernel must learn that its relay connection is up");
}
async fn source_request(
    router: &CommandRouter,
    request: serde_json::Value,
) -> Result<serde_json::Value, DaemonError> {
    request_as(router, request, |_| {}).await
}
/// The same request from a caller other than the owner's own client.
async fn request_as(
    router: &CommandRouter,
    request: serde_json::Value,
    shape: impl FnOnce(&mut crate::runtime::command::KernelCaller),
) -> Result<serde_json::Value, DaemonError> {
    let request: LocalDaemonRequest =
        serde_json::from_value(request).expect("public account copy must parse");
    let mut command = KernelCommand::from_local_request(
        format!("account-copy-test-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(
            crate::runtime::command::KernelCommandSource::LocalIpc,
            "account-copy-test",
        )
        .await;
    shape(&mut command.caller);
    router
        .dispatch(command, request)
        .await
        .map(|response| serde_json::to_value(response).unwrap())
}
fn assert_code(result: Result<serde_json::Value, DaemonError>, code: &str, canary: &str) {
    let error = result.expect_err(code);
    let public = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(public.code, code, "unexpected safe error: {error}");
    assert!(!format!("{error:?} {error} {public:?}").contains(canary));
}
fn assert_native_files_clean(path: &Path, canary: &str) {
    if !path.exists() {
        return;
    }
    for entry in std::fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_native_files_clean(&path, canary);
        } else {
            assert_ne!(
                path.file_name().unwrap(),
                ".credentials.json",
                "a Vault copy must never create native token files"
            );
            assert!(
                !std::fs::read(path)
                    .unwrap()
                    .windows(canary.len())
                    .any(|bytes| bytes == canary.as_bytes()),
                "credential reached native profile/history"
            );
        }
    }
}

// Reviewer 1830: exercise the authenticated receiving entry without a live provider or relay.
struct ReviewCopyWait {
    source: DaemonConfig,
    target: DaemonConfig,
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    profiles: crate::account_profile::ProviderAccountProfileRegistry,
    vault: PathBuf,
}

impl ReviewCopyWait {
    async fn new(root: &Path) -> Self {
        let fixture = Self::locked(root).await;
        let existing = fixture
            .profiles
            .list("local", Some("claude"))
            .unwrap()
            .remove(0);
        let mut environment = fixture
            .profiles
            .resolve_environment("local", "claude", &existing.profile_id)
            .unwrap();
        environment.insert(
            crate::provider::CLAUDE_OAUTH_TOKEN_ENV.into(),
            "sk-ant-oat01-SYNTHETIC-verification-prerequisite".into(),
        );
        let checked =
            crate::provider::verify_claude_setup_token(&root.join("claude"), &environment);
        assert!(checked.is_ok(), "the synthetic verification fixture must work before exercising copy waits: {checked:?}");
        fixture
    }

    async fn locked(root: &Path) -> Self {
        let fake = root.join("claude");
        std::fs::write(&fake, r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.2.0; exit 0; fi
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{"output_tokens":7},"result":"OK"}'
"#).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("CHARIOX_CLAUDE_BIN", &fake);
        let source = config(root, "review-source");
        let mut target = config(root, "review-target");
        target.user_config.credential_vault.unlock_policy =
            crate::config::CredentialVaultUnlockPolicy::Always;
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(target.clone()).unwrap()));
        let profiles = app.lock().await.provider_account_profile_registry().clone();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 16));
        let vault = PathBuf::from(&target.user_config.credential_vault.path);
        crate::secret::unlock_chariox_encrypted_vault(
            &vault,
            "fixture-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let existing = profiles
            .create_managed("local", "claude", "Existing receiver login")
            .unwrap();
        crate::provider::store_provider_account_credential(
            &target,
            "local",
            "claude",
            &existing.profile_id,
            "sk-ant-oat01-SYNTHETIC-existing-receiver-canary",
            false,
        )
        .unwrap();
        crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
        Self {
            source,
            target,
            router,
            state: Arc::new(RwLock::new(RelayClientState::default())),
            profiles,
            vault,
        }
    }

    fn binding(
        &self,
        operation: &str,
        profile: &str,
    ) -> crate::provider_account_copy::ProviderAccountCopyBinding {
        crate::provider_account_copy::ProviderAccountCopyBinding {
            operation_id: operation.into(),
            provider: "claude".into(),
            source_profile_id: profile.into(),
            source_kernel_id: self.source.daemon_id.clone(),
            source_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &self.source.relay_public_key,
            ),
            target_kernel_id: self.target.daemon_id.clone(),
            target_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &self.target.relay_public_key,
            ),
            replace: false,
        }
    }

    async fn install(
        &self,
        binding: &crate::provider_account_copy::ProviderAccountCopyBinding,
        resume: bool,
    ) -> RelayPeerResponse {
        let identity = chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "copy-realm".into(),
            subject: self.source.daemon_id.clone(),
            subject_kind: RelaySubjectKind::Kernel,
            expires_at_ms: u64::MAX,
            token_id: Some("review-fixture".into()),
            user_id: Some("copy-owner".into()),
            public_key_thumbprint: Some(binding.source_key_thumbprint.clone()),
        };
        super::super::peer_requests::send_authenticated_peer_request_for_test(
            &self.router,
            &self.state,
            &self.source.daemon_id,
            identity,
            &self.source.relay_private_key,
            &self.target.relay_public_key,
            RelayPeerRequest::InstallProviderAccountCopy {
                binding: binding.clone(),
                credential: crate::provider_account_copy::ProviderAccountCopyCredential::new(
                    format!(
                        "sk-ant-oat01-SYNTHETIC-copied-canary-{}",
                        binding.source_profile_id
                    ),
                ),
                token_issued_at_ms: None,
                resume_after_unlock: resume,
            },
        )
        .await
        .unwrap()
    }

    fn unchanged(&self) -> (Vec<u8>, Vec<u8>) {
        (
            std::fs::read(self.target.account_profile_registry_path()).unwrap(),
            std::fs::read(&self.vault).unwrap(),
        )
    }

    async fn waiting(
        &self,
        binding: &crate::provider_account_copy::ProviderAccountCopyBinding,
    ) -> u64 {
        let before = self.unchanged();
        let reply = self.install(binding, false).await;
        let RelayPeerResponse::ProviderAccountCopyTargetVaultLocked { expires_at_ms } = reply
        else {
            panic!("locked receiving entry must wait: {reply:?}");
        };
        assert_eq!(
            self.unchanged(),
            before,
            "a waiting response cannot mask profile or credential mutation before unlock"
        );
        assert!(self
            .profiles
            .find("local", "claude", &binding.target_profile_id())
            .unwrap()
            .is_none());
        expires_at_ms
    }

    async fn cards(&self) -> Vec<serde_json::Value> {
        let status = source_request(
            &self.router,
            serde_json::json!({"GetCredentialVaultStatus":null}),
        )
        .await
        .unwrap();
        status["CredentialVaultStatus"]["copy_unlock_requests"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn unlock(&self) {
        source_request(
            &self.router,
            serde_json::json!({"UnlockCredentialVault": {
                "passphrase":"fixture-pass", "duration":{"kind":"once"}, "surface":"vault_window"
            }}),
        )
        .await
        .unwrap();
    }

    async fn resumed_install(
        &self,
        binding: &crate::provider_account_copy::ProviderAccountCopyBinding,
    ) -> RelayPeerResponse {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let reply = self.install(binding, true).await;
                if !matches!(
                    reply,
                    RelayPeerResponse::ProviderAccountCopyTargetVaultLocked { .. }
                ) {
                    return reply;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("an unlocked copy must acquire the one receiving lease")
    }
}

fn run_review_copy_wait(expired_reply: bool) {
    std::thread::Builder::new().name("review1830-copy-wait".into()).stack_size(32 * 1024 * 1024)
        .spawn(move || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async move {
            let _relay = relay_client_test_guard().await;
            let _home = RelayTestHome::new();
            let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
            let _restore = Environment(vec![("HOME", std::env::var_os("HOME")),
                ("CHARIOX_CLAUDE_BIN", std::env::var_os("CHARIOX_CLAUDE_BIN")),
                ("CHARIOX_LOG_DIR", std::env::var_os("CHARIOX_LOG_DIR"))]);
            std::fs::create_dir_all(root.join("native-home")).unwrap();
            std::env::set_var("HOME", root.join("native-home"));
            std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
            let fixture = ReviewCopyWait::new(&root).await;
            let profile_count = fixture.profiles.list("local", Some("claude")).unwrap().len();
            let first = fixture.binding("review-copy-a", "source-profile-a");
            let first_expires = fixture.waiting(&first).await;
            let first_cards = fixture.cards().await;
            assert_eq!(first_cards.len(), 1, "the first copy must have one public unlock receipt");
            let first_card_id = first_cards[0]["interaction_id"].as_str().unwrap().to_string();
            let second = fixture.binding("review-copy-b", "source-profile-b");
            let expires = first_expires.max(fixture.waiting(&second).await);
            let both_cards = fixture.cards().await;
            assert_eq!(both_cards.len(), 2, "distinct pending copies must have distinct public card receipts");
            let second_card_id = both_cards.iter().filter_map(|card| card["interaction_id"].as_str())
                .find(|id| *id != first_card_id).expect("the second copy has its own public interaction id").to_string();
            fixture.unlock().await;
            let first_reply = fixture.resumed_install(&first).await;
            let expected = crate::provider_account_copy::ProviderAccountCopyReceipt::installed(&first);
            assert!(matches!(&first_reply, RelayPeerResponse::ProviderAccountCopyInstalled { receipt } if receipt == &expected),
                "the first actual receiving response must contain its committed receipt: {first_reply:?}");
            assert!(!crate::secret::chariox_encrypted_vault_status(&fixture.vault).unwrap().unlocked,
                "Ask every time consumes exactly one receiving unlock");
            assert_eq!(fixture.profiles.list("local", Some("claude")).unwrap().len(), profile_count + 1);
            if expired_reply {
                // This real encrypted install response is never delivered to the source.
                drop(first_reply);
                let installed = fixture.unchanged();
                let remaining = expires.saturating_sub(crate::session::unix_epoch_ms());
                tokio::time::pause();
                tokio::time::advance(Duration::from_millis(remaining) + Duration::from_secs(1)).await;
                tokio::time::resume();
                let retried = fixture.install(&first, true).await;
                assert!(matches!(&retried, RelayPeerResponse::ProviderAccountCopyInstalled { receipt } if receipt == &expected),
                    "a same-operation authenticated retry after wait expiry must return the committed receipt: {retried:?}");
                let unserved = fixture.install(&second, true).await;
                assert!(matches!(&unserved, RelayPeerResponse::ProviderAccountCopyFailed { code }
                    if code == "provider_account_copy_cancelled"),
                    "expiry without a committed install must remain cancelled: {unserved:?}");
                assert!(fixture.profiles.find("local", "claude", &second.target_profile_id()).unwrap().is_none());
                assert_eq!(fixture.unchanged(), installed, "receipt replay must not install twice");
            } else {
                let pending = fixture.install(&second, true).await;
                assert!(matches!(pending, RelayPeerResponse::ProviderAccountCopyTargetVaultLocked { .. }),
                    "an unserved distinct copy must remain actionable after the first single-use unlock: {pending:?}");
                assert!(fixture.profiles.find("local", "claude", &second.target_profile_id()).unwrap().is_none());
                let remaining_cards = fixture.cards().await;
                assert_eq!(remaining_cards.len(), 1, "exactly the unserved copy must remain actionable");
                assert_eq!(remaining_cards[0]["interaction_id"].as_str(), Some(second_card_id.as_str()),
                    "the unserved copy keeps its actual public card receipt");
                fixture.unlock().await;
                let second_reply = fixture.resumed_install(&second).await;
                assert!(matches!(&second_reply, RelayPeerResponse::ProviderAccountCopyInstalled { receipt }
                    if receipt == &crate::provider_account_copy::ProviderAccountCopyReceipt::installed(&second)));
                assert_eq!(fixture.profiles.list("local", Some("claude")).unwrap().len(), profile_count + 2);
            }
            crate::secret::lock_chariox_encrypted_vault(&fixture.vault).unwrap();
        })).unwrap().join().unwrap_or_else(|error| std::panic::resume_unwind(error));
}

// These checks stop before provider verification and preserve native isolation.
fn run_review_synthetic_wait(failed_first_copy: bool) {
    std::thread::Builder::new().name("review1830-synthetic-wait".into()).stack_size(32 * 1024 * 1024)
        .spawn(move || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async move {
            let _relay = relay_client_test_guard().await;
            let _home = RelayTestHome::new();
            let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
            let _restore = Environment(vec![("CHARIOX_CLAUDE_BIN", std::env::var_os("CHARIOX_CLAUDE_BIN"))]);
            let fixture = ReviewCopyWait::locked(&root).await;
            let first = fixture.binding("synthetic-copy-a", "synthetic-profile-a");
            let second = fixture.binding("synthetic-copy-b", "synthetic-profile-b");
            let before = fixture.unchanged();
            let expires = fixture.waiting(&first).await;
            let first_cards = fixture.cards().await;
            assert_eq!(first_cards.len(), 1);
            let first_id = first_cards[0]["interaction_id"].as_str().unwrap().to_string();
            let second_expires = fixture.waiting(&second).await;
            let cards = fixture.cards().await;
            assert_eq!(cards.len(), 2);
            let second_id = cards.iter().filter_map(|card| card["interaction_id"].as_str())
                .find(|id| *id != first_id).expect("the second wait has a distinct public receipt").to_string();
            assert!(matches!(fixture.install(&first, false).await,
                RelayPeerResponse::ProviderAccountCopyTargetVaultLocked { expires_at_ms } if expires_at_ms == expires),
                "a repeated locked request must replay its exact advertised wait receipt");
            assert_eq!(fixture.cards().await, cards, "a retry cannot create another approval");
            assert_eq!(fixture.unchanged(), before, "waiting retries leave profile and credential bytes unchanged");
            let mut wrong = first.clone();
            wrong.source_profile_id = "another-profile".into();
            assert!(matches!(fixture.install(&wrong, true).await,
                RelayPeerResponse::ProviderAccountCopyFailed { code } if code == "provider_account_copy_conflict"));
            if failed_first_copy {
                // Existing RecoverableRetry uses a missing receiving CLI to fail before native launch.
                std::fs::rename(root.join("claude"), root.join("claude.saved")).unwrap();
                fixture.unlock().await;
                let reply = fixture.resumed_install(&first).await;
                assert!(matches!(&reply, RelayPeerResponse::ProviderAccountCopyFailed { code }
                    if code == "provider_account_copy_cli_missing"), "first copy must fail before native launch: {reply:?}");
                assert!(!crate::secret::chariox_encrypted_vault_status(&fixture.vault).unwrap().unlocked,
                    "the first actual attempt consumes its single-use approval");
                assert!(fixture.profiles.find("local", "claude", &first.target_profile_id()).unwrap().is_none());
                let pending = fixture.install(&second, true).await;
                assert!(matches!(pending, RelayPeerResponse::ProviderAccountCopyTargetVaultLocked { expires_at_ms }
                    if expires_at_ms == second_expires),
                    "the unserved second copy must keep its original actionable wait after the first attempt: {pending:?}");
                let remaining = fixture.cards().await;
                assert_eq!(remaining.len(), 1);
                assert_eq!(remaining[0]["interaction_id"].as_str(), Some(second_id.as_str()));
            } else {
                let remaining = expires.max(second_expires).saturating_sub(crate::session::unix_epoch_ms());
                tokio::time::pause();
                tokio::time::advance(Duration::from_millis(remaining) + Duration::from_secs(1)).await;
                tokio::time::resume();
                for binding in [&first, &second] {
                    assert!(matches!(fixture.install(binding, true).await,
                        RelayPeerResponse::ProviderAccountCopyFailed { code } if code == "provider_account_copy_cancelled"),
                        "expiry without an install stays terminal");
                }
                assert!(fixture.cards().await.is_empty());
                assert_eq!(fixture.unchanged(), before, "expiry never installs a copied account");
            }
            assert!(fixture.profiles.find("local", "claude", &second.target_profile_id()).unwrap().is_none());
            crate::secret::lock_chariox_encrypted_vault(&fixture.vault).unwrap();
        })).unwrap().join().unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn account_copy_review1830_synthetic_second_copy_keeps_approval_after_first_cli_failure() {
    crate::test_support::isolated_env_test!();
    run_review_synthetic_wait(true);
}

#[test]
fn account_copy_review1830_synthetic_locked_retry_preserves_wait_and_stored_accounts() {
    crate::test_support::isolated_env_test!();
    run_review_synthetic_wait(false);
}

#[test]
fn account_copy_review1830_distinct_single_use_unlocks_keep_each_copy_actionable() {
    crate::test_support::isolated_env_test!();
    run_review_copy_wait(false);
}

#[test]
fn account_copy_review1830_committed_receipt_survives_lost_reply_and_expired_wait() {
    crate::test_support::isolated_env_test!();
    run_review_copy_wait(true);
}

#[test]
fn account_copy_review1830_source_reconciles_committed_receipt_after_expired_wait() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::SourceExpiredReceipt);
}

async fn review_copy_progress(router: &CommandRouter, operation: &str) -> serde_json::Value {
    let listed = source_request(
        router,
        serde_json::json!({"ListProviderAccountProfiles":{}}),
    )
    .await
    .unwrap();
    listed["ProviderAccountProfilesListed"]["copies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|copy| {
            [
                &copy["operation_id"],
                &copy["wait"]["operation_id"],
                &copy["receipt"]["operation_id"],
            ]
            .into_iter()
            .any(|id| id == operation)
        })
        .cloned()
        .unwrap_or_default()
}

async fn review_wait_copy_status(
    router: &CommandRouter,
    operation: &str,
    status: &str,
) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let progress = review_copy_progress(router, operation).await;
            if progress["status"] == status {
                return progress;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the source must report its actual copy settlement")
}

#[test]
fn account_copy_source_and_encrypted_install_drill() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::Serial);
}

#[test]
fn account_copy_same_kernel_links_share_the_source_credential() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("same-kernel-account-link", move || async move {
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let config = config(&root, "linked");
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
        let profiles = app.lock().await.provider_account_profile_registry().clone();
        let router = CommandRouter::with_interactive_capacity_from_app(app, 16);
        let key =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        for provider in ["codex", "claude", "opencode"] {
            let source = profiles
                .create_managed("local", provider, "Source")
                .unwrap();
            let source = profiles
                .update_observation(
                    "local",
                    provider,
                    &source.profile_id,
                    crate::account_profile::ProviderAccountAuthState::Authenticated,
                    Some(format!("{provider}@example.invalid")),
                    None,
                    None,
                    None,
                )
                .unwrap();
            let environment = profiles
                .resolve_environment("local", provider, &source.profile_id)
                .unwrap();
            let request = serde_json::json!({"CopyProviderAccountToKernel":{
                "provider":provider,"account_profile":source.profile_id,
                "operation_id":format!("link-{provider}"),"target_kernel_id":config.daemon_id,
                "target_key_thumbprint":key,"replace":false
            }});
            let offers = source_request(
                &router,
                serde_json::json!({"ListProviderAccountCopyOffers":{}}),
            )
            .await
            .unwrap();
            assert!(
                offers["ProviderAccountCopyOffers"]["offers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|offer| offer["provider"] == provider
                        && offer["account_profile"] == source.profile_id
                        && offer["source_kernel_id"] == config.daemon_id),
                "an authenticated local profile can be linked while relay is disconnected"
            );
            let response = source_request(&router, request.clone()).await.unwrap();
            let id = response["ProviderAccountCopied"]["receipt"]["account_profile"]
                .as_str()
                .unwrap();
            assert_ne!(id, source.profile_id);
            let linked = profiles.get("local", provider, id).unwrap();
            assert_eq!(
                linked.origin,
                crate::account_profile::ProviderAccountProfileOrigin::Linked
            );
            assert_eq!(
                linked.auth_state,
                crate::account_profile::ProviderAccountAuthState::Authenticated
            );
            assert_eq!(
                profiles.resolve_environment("local", provider, id).unwrap(),
                environment,
                "a same-kernel link shares the credential instead of copying its refresh lineage"
            );
            assert_eq!(
                source_request(&router, request.clone()).await.unwrap(),
                response
            );
            assert_eq!(source_request(&router, serde_json::json!({"CopyProviderAccountFromKernel":{
                "provider":provider,"account_profile":source.profile_id,
                "operation_id":format!("link-{provider}"),"source_kernel_id":config.daemon_id,
                "source_key_thumbprint":key,"replace":false
            }})).await.unwrap(), response);
            let mut conflict = request.clone();
            conflict["CopyProviderAccountToKernel"]["operation_id"] =
                format!("second-{provider}").into();
            assert_code(
                source_request(&router, conflict).await,
                "provider_account_copy_conflict",
                "synthetic",
            );
            profiles
                .update_observation(
                    "local",
                    provider,
                    id,
                    crate::account_profile::ProviderAccountAuthState::Authenticated,
                    source.identity_summary.clone(),
                    None,
                    None,
                    None,
                )
                .unwrap();
            assert_eq!(
                profiles
                    .get("local", provider, &source.profile_id)
                    .unwrap()
                    .auth_state,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                "linked identities are the same credential source, not competing logins"
            );
            let mut missing = request;
            missing["CopyProviderAccountToKernel"]["account_profile"] = "missing".into();
            assert_code(
                source_request(&router, missing).await,
                "provider_account_copy_profile",
                "synthetic",
            );
            source_request(
                &router,
                serde_json::json!({"RemoveProviderAccountProfile":{
                    "provider":provider, "account_profile":id
                }}),
            )
            .await
            .unwrap();
            assert!(profiles.get("local", provider, id).is_err());
            assert_eq!(
                profiles
                    .resolve_environment("local", provider, &source.profile_id)
                    .unwrap(),
                environment
            );
            assert!(
                config
                    .account_profile_registry_path()
                    .parent()
                    .unwrap()
                    .join("provider-accounts/local")
                    .join(provider)
                    .join(&source.profile_id)
                    .is_dir(),
                "unlinking must not delete the source folder"
            );
        }
    });
}

#[test]
fn account_copy_repaired_background_failure_retries_the_same_operation() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::RecoverableRetry);
}

#[test]
fn account_copy_repaired_relay_failure_rearms_the_same_wait() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::RecoverableRelay);
}

#[test]
fn account_copy_reports_a_lost_relay_once_its_direct_link_ends() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::DirectLinkEnds);
}

#[test]
fn account_copy_finishes_over_a_direct_link_after_the_relay_is_gone() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::DirectLinkFinishes);
}

#[test]
fn account_copy_verification_allows_unrelated_profile_operations() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::RegistryAccess);
}

#[test]
fn account_copy_verification_revalidates_changed_profile() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::ChangedProfile);
}

#[test]
fn account_copy_bidirectional_encrypted_installs_do_not_hold_source_vaults() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::Bidirectional);
}

#[test]
fn account_copy_recipient_consent_and_independent_removal() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::Recipient);
}

/// Row 263: a rented Chariox machine holds only the machine credential its rental bootstrap
/// issued, so Cloud lists it for account copy alone and never as a kernel-grant peer.
#[test]
fn account_copy_installs_on_a_rented_machine_enrolled_with_a_machine_credential() {
    crate::test_support::isolated_env_test!();
    run_account_copy_drill(CopyScenario::RentedReceiver);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyScenario {
    RentedReceiver,
    Recipient,
    Serial,
    RecoverableRetry,
    RecoverableRelay,
    DirectLinkEnds,
    DirectLinkFinishes,
    RegistryAccess,
    ChangedProfile,
    Bidirectional,
    SourceExpiredReceipt,
}

/// The copied token is older than the copy, so a date reset by the copy is visible.
const COPIED_TOKEN_ISSUED_AT_MS: u64 = 1_700_000_000_000;

fn run_account_copy_drill(scenario: CopyScenario) {
    let drill = move || async move {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let names = [
            "HOME",
            "CHARIOX_CLAUDE_BIN",
            "CHARIOX_CODEX_BIN",
            "CHARIOX_LOG_DIR",
            "CHARIOX_KERNEL_DIRECT_UDP_PORT",
        ];
        let _restore = Environment(
            names
                .iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect(),
        );
        std::env::set_var("HOME", root.join("native-home"));
        std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
        if scenario == CopyScenario::RecoverableRelay {
            // An open direct link carries the copy for up to 10 s after the relay is gone.
            // This drill is about a machine that only the relay can reach.
            std::env::set_var("CHARIOX_KERNEL_DIRECT_UDP_PORT", "off");
        }
        let fake = root.join("claude");
        std::fs::write(&fake, format!(r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.2.0; exit 0; fi
if [ -f '{root}/pause' ]; then
 touch '{root}/entered'
 while [ -f '{root}/pause' ]; do sleep 0.02; done
fi
if [ -f '{root}/interrupt' ]; then
 rm '{root}/interrupt'
 mv '{root}/target/provider-accounts.json' '{root}/target/provider-accounts.json.backup'
 mkdir '{root}/target/provider-accounts.json'
fi
if [ -f '{root}/reject' ]; then
 printf '{{"type":"result","is_error":true,"api_error_status":401,"result":"%s"}}\n' "$CLAUDE_CODE_OAUTH_TOKEN"
 exit 1
fi
printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{{"output_tokens":7}},"result":"OK"}}'
"#, root=root.display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("CHARIOX_CLAUDE_BIN", &fake);
        let mut source = config(&root, "source");
        let mut target = config(&root, "target");
        target.accept_remote_leases = true;
        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        source.cloud_relay.as_mut().unwrap().api_url = cloud_url.clone();
        target.cloud_relay.as_mut().unwrap().api_url = cloud_url;
        if scenario == CopyScenario::RentedReceiver {
            let rented = target.cloud_relay.as_mut().unwrap();
            rented.kernel_id = None;
            rented.kernel_credential = None;
            rented.kernel_public_key_thumbprint = None;
            rented.machine_credential = Some(format!("mcred_{}", "r".repeat(43)));
        }
        let rented_scenario = scenario == CopyScenario::RentedReceiver;
        let peers:Vec<_>=[&source,&target].into_iter().map(|config|serde_json::json!({
            "targetId":config.daemon_id, "peer":{
                "relayRealmId":"copy-realm", "machineId":config.host_machine_id,
                "kernelId":config.daemon_id,"relayPublicKey":config.relay_public_key,
                "keyThumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
            }
        })).collect();
        let omit_target = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let omit_for_server = omit_target.clone();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _=stopped_cloud.changed()=>break,
                    accepted=cloud.accept()=>{
                        let (mut socket,_)=accepted.unwrap();
                        let mut buffer=[0u8;8192];let read=socket.read(&mut buffer).await.unwrap();
                        let request_text=String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase();
                        let for_copy=request_text.contains("purpose=provider_account_copy");
                        // Cloud's directory knows a caller by a credential header only.
                        if rented_scenario && !request_text.contains("x-chariox-kernel-credential:") && !request_text.contains("x-chariox-machine-credential: mcred_") {
                            socket.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                            continue;
                        }
                        // A rented machine is listed for account copy only.
                        let peers=if omit_for_server.load(std::sync::atomic::Ordering::SeqCst) || (rented_scenario && !for_copy) { &peers[..1] } else { &peers[..] };
                        let body=serde_json::json!({"peers":peers}).to_string();
                        let reply=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body);
                        socket.write_all(reply.as_bytes()).await.unwrap();
                    }
                }
            }
        });
        let verifier = ScopedTokenVerifier::new(
            BTreeMap::from([
                (source.relay_token.clone().unwrap(), claim(&source)),
                (target.relay_token.clone().unwrap(), claim(&target)),
            ]),
            None,
        );
        let relay = RelayServer::with_auth_verifier(
            RelayConfig {
                host: "127.0.0.1".into(),
                port: 0,
                shared_token: None,
            },
            RelayAuthVerifier::ScopedToken(verifier),
        );
        let listener = relay.bind_listener().await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let registry = relay.registry();
        let (stop_relay, stopped_relay) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            relay
                .run_listener_until(listener, async {
                    let _ = stopped_relay.await;
                })
                .await
                .unwrap();
        });
        source.relay_url = Some(url.clone());
        target.relay_url = Some(url.clone());
        if matches!(
            scenario,
            CopyScenario::Recipient | CopyScenario::SourceExpiredReceipt
        ) {
            target.user_config.credential_vault.unlock_policy =
                crate::config::CredentialVaultUnlockPolicy::Always;
        }
        let source_app = Arc::new(Mutex::new(DaemonApp::bootstrap(source.clone()).unwrap()));
        let target_app = Arc::new(Mutex::new(DaemonApp::bootstrap(target.clone()).unwrap()));
        let worker_app = target_app.clone();
        let source_state = source_app.lock().await.relay_client_state();
        let target_state = target_app.lock().await.relay_client_state();
        let source_profiles = source_app
            .lock()
            .await
            .provider_account_profile_registry()
            .clone();
        let target_profiles = target_app
            .lock()
            .await
            .provider_account_profile_registry()
            .clone();
        let source_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            source_app, 16,
        ));
        let target_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            target_app, 16,
        ));
        let (stop_source, stopped_source) = watch::channel(false);
        let (stop_target, stopped_target) = watch::channel(false);
        let mut source_task =
            tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
                source_router.clone(),
                source_state.clone(),
                stopped_source,
                url.clone(),
                source.relay_token.clone().unwrap(),
            ));
        let target_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            target_router.clone(),
            target_state.clone(),
            stopped_target,
            url.clone(),
            target.relay_token.clone().unwrap(),
        ));
        wait_for_copy_peer(registry.clone(), &source.daemon_id).await;
        wait_for_copy_peer(registry.clone(), &target.daemon_id).await;
        let source_vault = PathBuf::from(&source.user_config.credential_vault.path);
        let target_vault = PathBuf::from(&target.user_config.credential_vault.path);
        crate::secret::unlock_chariox_encrypted_vault(
            &source_vault,
            "fixture-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            &target_vault,
            "fixture-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let canary = "sk-ant-oat01-SYNTHETIC-ACCOUNT-COPY-NEVER-PUBLISH";
        let profile = source_profiles
            .create_managed("local", "claude", "Source")
            .unwrap();
        if scenario == CopyScenario::Recipient {
            // A native Claude login has no Vault credential. The remote-spawn
            // refusal tells the owner what to do about it; every step it names
            // must work here: refused first, then offered and copied.
            let native_login = std::path::PathBuf::from(
                &source_profiles
                    .resolve_environment("local", "claude", &profile.profile_id)
                    .unwrap()["CLAUDE_CONFIG_DIR"],
            )
            .join(".credentials.json");
            std::fs::write(
                &native_login,
                r#"{"claudeAiOauth":{"accessToken":"native-login","refreshToken":"native-refresh"}}"#,
            )
            .unwrap();
            source_profiles
                .update_observation(
                    "local",
                    "claude",
                    &profile.profile_id,
                    crate::account_profile::ProviderAccountAuthState::Authenticated,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            let published_copyable = |registry: Arc<
                RwLock<chariox_relay::server::RelayRegistry>,
            >| {
                let daemon_id = source.daemon_id.clone();
                let account_profile = profile.profile_id.clone();
                async move {
                    registry
                        .read()
                        .await
                        .daemon_in_realm("copy-realm", &daemon_id)
                        .and_then(|registration| {
                            registration
                                .provider_accounts
                                .iter()
                                .find(|account| {
                                    account.account_id.as_deref() == Some(account_profile.as_str())
                                })
                                .map(|account| account.copyable)
                        })
                }
            };
            tokio::time::timeout(Duration::from_secs(10), async {
                while published_copyable(registry.clone()).await.is_none() {
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the native login must reach the relay registration");
            assert_eq!(published_copyable(registry.clone()).await, Some(false));
            assert_code(
                source_request(
                    &source_router,
                    serde_json::json!({"CopyProviderAccountToKernel":{
                        "provider":"claude", "account_profile":profile.profile_id, "operation_id":"native-only",
                        "target_kernel_id":target.daemon_id,
                        "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key),
                        "replace":false
                    }}),
                )
                .await,
                "provider_account_copy_profile",
                canary,
            );
            assert_code(
                source_request(
                    &target_router,
                    serde_json::json!({"CopyProviderAccountFromKernel":{
                        "provider":"claude", "account_profile":profile.profile_id, "operation_id":"native-only-pull",
                        "source_kernel_id":source.daemon_id,
                        "source_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&source.relay_public_key),
                        "replace":false
                    }}),
                )
                .await,
                "provider_account_copy_profile",
                canary,
            );
            // The advised step: create the setup-token login for that profile.
            source_request(
                &source_router,
                serde_json::json!({"SetProviderAccountCredential":{
                    "provider":"claude", "account_profile":profile.profile_id, "value":canary, "overwrite":false
                }}),
            )
            .await
            .unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                while published_copyable(registry.clone()).await != Some(true) {
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the setup-token login must be offered as copyable");
            // The native refresh-token login stays: the home kernel keeps sending it with a remote launch.
        } else {
            crate::provider::store_provider_account_credential_with_issued_at(
                &source,
                "local",
                "claude",
                &profile.profile_id,
                canary,
                false,
                Some(COPIED_TOKEN_ISSUED_AT_MS),
            )
            .unwrap();
            source_profiles
                .update_observation(
                    "local",
                    "claude",
                    &profile.profile_id,
                    crate::account_profile::ProviderAccountAuthState::Authenticated,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
        }
        let second = source_profiles
            .create_managed("local", "claude", "Second")
            .unwrap();
        crate::provider::store_provider_account_credential(
            &source,
            "local",
            "claude",
            &second.profile_id,
            canary,
            false,
        )
        .unwrap();
        source_profiles
            .update_observation(
                "local",
                "claude",
                &second.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let third = source_profiles
            .create_managed("local", "claude", "Third")
            .unwrap();
        crate::provider::store_provider_account_credential(
            &source,
            "local",
            "claude",
            &third.profile_id,
            canary,
            false,
        )
        .unwrap();
        source_profiles
            .update_observation(
                "local",
                "claude",
                &third.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let source_before = std::fs::read(source.account_profile_registry_path()).unwrap();
        let mut request = serde_json::json!({"CopyProviderAccountToKernel":{
            "provider":"claude", "account_profile":profile.profile_id, "operation_id":"copy-1",
            "target_kernel_id":target.daemon_id, "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key),"replace":false
        }});
        if scenario == CopyScenario::SourceExpiredReceipt {
            target_router
                .runtime_state()
                .test_set_account_copy_unlock_wait(Duration::from_secs(8));
            request["CopyProviderAccountToKernel"]["operation_id"] = "review-source-retry".into();
            crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
            let waiting = source_request(&source_router, request.clone())
                .await
                .unwrap();
            let expires = waiting["ProviderAccountCopyWaiting"]["wait"]["expires_at_ms"]
                .as_u64()
                .expect("the initial public source request must wait on the locked receiver");
            let binding = crate::provider_account_copy::ProviderAccountCopyBinding {
                operation_id: "review-source-retry".into(),
                provider: "claude".into(),
                source_profile_id: profile.profile_id.clone(),
                source_kernel_id: source.daemon_id.clone(),
                source_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                    &source.relay_public_key,
                ),
                target_kernel_id: target.daemon_id.clone(),
                target_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                    &target.relay_public_key,
                ),
                replace: false,
            };
            let expected = serde_json::to_value(
                crate::provider_account_copy::ProviderAccountCopyReceipt::installed(&binding),
            )
            .unwrap();
            let (observer, mut observations) = tokio::sync::mpsc::unbounded_channel();
            target_state
                .write()
                .await
                .test_set_authenticated_peer_request_observer(observer);
            source_request(&target_router, serde_json::json!({"UnlockCredentialVault":{
                "passphrase":"fixture-pass", "duration":{"kind":"once"}, "surface":"vault_window"
            }})).await.unwrap();
            use super::super::connection_state::TestPeerRequestObservation;
            let observation = tokio::time::timeout(Duration::from_secs(10), observations.recv())
                .await
                .unwrap();
            let Some(TestPeerRequestObservation::InstallProviderAccountCopy {
                operation_id,
                release,
            }) = observation
            else {
                panic!("the resumed actual install must reach authenticated receiving admission");
            };
            assert_eq!(operation_id, "review-source-retry");
            target_state
                .write()
                .await
                .test_clear_authenticated_peer_request_observer();
            {
                // Lose only the real install's reply, while the receiver is paused before commit.
                let mut state = source_state.write().await;
                assert_eq!(
                    state.pending_peer_requests.len(),
                    1,
                    "exactly the paused install has a source reply channel"
                );
                state.pending_peer_requests.clear();
            }
            release.send(()).unwrap();
            let failed =
                review_wait_copy_status(&source_router, "review-source-retry", "failed").await;
            assert_eq!(failed["code"], "provider_account_copy_unavailable");
            tokio::time::timeout(Duration::from_secs(10), async {
                while target_profiles
                    .find("local", "claude", &binding.target_profile_id())
                    .unwrap()
                    .is_none()
                    || crate::secret::chariox_encrypted_vault_status(&target_vault)
                        .unwrap()
                        .unlocked
                {
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the receiver must really commit the install whose reply was lost");
            assert_eq!(
                target_profiles
                    .get("local", "claude", &binding.target_profile_id())
                    .unwrap()
                    .auth_state,
                crate::account_profile::ProviderAccountAuthState::Authenticated
            );
            assert!(
                !crate::secret::chariox_encrypted_vault_status(&target_vault)
                    .unwrap()
                    .unlocked
            );
            let committed_profiles = std::fs::read(target.account_profile_registry_path()).unwrap();
            let committed_credentials = std::fs::read(&target_vault).unwrap();

            let mut cancelled = request.clone();
            cancelled["CopyProviderAccountToKernel"]["operation_id"] =
                "review-source-cancelled".into();
            cancelled["CopyProviderAccountToKernel"]["account_profile"] =
                third.profile_id.clone().into();
            assert!(source_request(&source_router, cancelled.clone())
                .await
                .unwrap()
                .get("ProviderAccountCopyWaiting")
                .is_some());
            let status = source_request(
                &target_router,
                serde_json::json!({"GetCredentialVaultStatus":null}),
            )
            .await
            .unwrap();
            let cards = status["CredentialVaultStatus"]["copy_unlock_requests"]
                .as_array()
                .unwrap();
            assert_eq!(
                cards.len(),
                1,
                "the cancelled operation is the only unserved public copy card"
            );
            let card = &cards[0];
            source_request(
                &target_router,
                serde_json::json!({"AnswerUserDomainInteraction":{
                    "interaction_id":card["interaction_id"], "choice_id":"cancel"
                }}),
            )
            .await
            .unwrap();
            assert_eq!(
                review_wait_copy_status(&source_router, "review-source-cancelled", "failed").await
                    ["code"],
                "provider_account_copy_cancelled"
            );
            let mut unserved = request.clone();
            unserved["CopyProviderAccountToKernel"]["operation_id"] =
                "review-source-unserved".into();
            unserved["CopyProviderAccountToKernel"]["account_profile"] =
                second.profile_id.clone().into();
            let waiting = source_request(&source_router, unserved.clone())
                .await
                .unwrap();
            let expires = expires.max(
                waiting["ProviderAccountCopyWaiting"]["wait"]["expires_at_ms"]
                    .as_u64()
                    .unwrap(),
            );
            let remaining = expires.saturating_sub(crate::session::unix_epoch_ms());
            // Expire the copy while the live relay continues to service peer heartbeats.
            sleep(Duration::from_millis(remaining) + Duration::from_millis(100)).await;
            assert_eq!(
                review_wait_copy_status(&source_router, "review-source-unserved", "failed").await
                    ["code"],
                "provider_account_copy_cancelled"
            );
            assert_code(
                source_request(&source_router, cancelled).await,
                "provider_account_copy_cancelled",
                canary,
            );
            assert_code(
                source_request(&source_router, unserved).await,
                "provider_account_copy_cancelled",
                canary,
            );
            let mut wrong_binding = request.clone();
            wrong_binding["CopyProviderAccountToKernel"]["account_profile"] =
                third.profile_id.clone().into();
            assert_code(
                source_request(&source_router, wrong_binding).await,
                "provider_account_copy_conflict",
                canary,
            );
            let reconciled = source_request(&source_router, request.clone()).await;
            assert!(reconciled.as_ref().is_ok_and(|reply| reply["ProviderAccountCopied"]["receipt"] == expected),
                "the SAME source operation after its wait deadline must reconcile the receiver's committed receipt: {reconciled:?}");
            let reconciled = reconciled.unwrap();
            assert_eq!(
                source_request(&source_router, request).await.unwrap(),
                reconciled
            );
            assert_eq!(
                std::fs::read(target.account_profile_registry_path()).unwrap(),
                committed_profiles
            );
            assert_eq!(
                std::fs::read(&target_vault).unwrap(),
                committed_credentials,
                "source receipt reconciliation cannot install twice"
            );
            let _ = stop_target.send(true);
            let _ = stop_source.send(true);
            tokio::time::timeout(Duration::from_secs(5), target_task)
                .await
                .unwrap()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), source_task)
                .await
                .unwrap()
                .unwrap();
            let _ = stop_cloud.send(true);
            cloud_task.await.unwrap();
            let _ = stop_relay.send(());
            relay_task.await.unwrap();
            crate::secret::lock_chariox_encrypted_vault(&source_vault).unwrap();
            crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
            return;
        }
        if scenario == CopyScenario::Recipient {
            // The connector republishes the new login by itself; nothing here
            // sends a registration.
            let registration = source_router.relay_registration();
            assert!(registration.provider_accounts.iter().any(|account| account
                .account_id
                .as_deref()
                == Some(profile.profile_id.as_str())
                && account.copyable));
            let offers = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let response = source_request(
                        &target_router,
                        serde_json::json!({"ListProviderAccountCopyOffers":{}}),
                    )
                    .await
                    .unwrap();
                    let offers = response["ProviderAccountCopyOffers"]["offers"]
                        .as_array()
                        .unwrap()
                        .clone();
                    if !offers.is_empty() {
                        break offers;
                    }
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("authenticated source metadata must become visible");
            assert!(!serde_json::to_string(&offers).unwrap().contains(canary));
            assert!(offers
                .iter()
                .all(|offer| offer["target_kernel_id"] == target.daemon_id
                    && offer["source_kernel_id"] == source.daemon_id));
            for kind in [RelaySubjectKind::Kernel, RelaySubjectKind::Machine] {
                for case in [
                    "owner",
                    "realm",
                    "target-key",
                    "target-id",
                    "unbound",
                    "expired",
                    "unenrolled",
                ] {
                    let mut request = crate::local::CopyProviderAccountToKernelRequest {
                        provider: "claude".into(),
                        account_profile: profile.profile_id.clone(),
                        operation_id: "invalid-recipient".into(),
                        target_kernel_id: target.daemon_id.clone(),
                        target_key_thumbprint:
                            crate::runtime::terminal_pairings::public_key_thumbprint(
                                &target.relay_public_key,
                            ),
                        replace: false,
                    };
                    let mut identity = chariox_relay::protocol::RelayCallerIdentity {
                        realm_id: "copy-realm".into(),
                        subject: target.daemon_id.clone(),
                        subject_kind: kind,
                        expires_at_ms: crate::session::unix_epoch_ms() + 3_600_000,
                        token_id: Some("fixture".into()),
                        user_id: Some("copy-owner".into()),
                        public_key_thumbprint: Some(request.target_key_thumbprint.clone()),
                    };
                    match case {
                        "owner" => identity.user_id = Some("another-owner".into()),
                        "realm" => identity.realm_id = "another-realm".into(),
                        "target-key" => request.target_key_thumbprint = "c".repeat(64),
                        "target-id" => request.target_kernel_id = "another-target".into(),
                        "unbound" => identity.public_key_thumbprint = None,
                        "expired" => identity.expires_at_ms = 1,
                        "unenrolled" => {
                            omit_target.store(true, std::sync::atomic::Ordering::SeqCst)
                        }
                        _ => unreachable!(),
                    }
                    let result = crate::transport::relay_client::peer_requests::send_authenticated_peer_request_for_test(
                        &source_router, &Arc::new(RwLock::new(RelayClientState::default())),
                        &target.daemon_id, identity, &target.relay_private_key, &source.relay_public_key,
                        RelayPeerRequest::RequestProviderAccountCopy { request },
                    ).await;
                    omit_target.store(false, std::sync::atomic::Ordering::SeqCst);
                    let public = match result {
                        Ok(response) => serde_json::to_value(response).unwrap(),
                        Err(error) => serde_json::to_value(error).unwrap(),
                    };
                    assert!(
                        public.to_string().contains("unauthorized"),
                        "{kind:?} {case}: {public}"
                    );
                    assert!(!public.to_string().contains(canary));
                    assert!(target_profiles
                        .list("local", Some("claude"))
                        .unwrap()
                        .iter()
                        .all(|p| !p.profile_id.starts_with("copy-")));
                }
            }
            // The owner's own client choosing the offer is the consent; any
            // other live owner-agent caller still gets the kernel decision,
            // while an unverified caller is refused before raising a card.
            let (copy_agent_id, copy_run_id) = {
                let target_state = target_router.runtime_state();
                let mut app = target_state.app.lock().await;
                let owner = app
                    .config()
                    .cloud_relay
                    .as_ref()
                    .map(|p| p.user_id.clone())
                    .unwrap_or_else(|| crate::session::DEFAULT_LOCAL_USER_ID.to_string());
                let workspace = target_vault
                    .parent()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                let room = app
                    .sessions_mut()
                    .create_session(
                        crate::session::CreateSessionRequest::new(&workspace, &workspace)
                            .with_owner_user_id(&owner),
                    )
                    .unwrap();
                let agent = crate::app::KernelSessionService::new(&mut app)
                    .spawn_agent(
                        crate::agent::CreateAgentRequest::new(room.id(), "dev-stub")
                            .with_owner_user_id(&owner),
                    )
                    .unwrap();
                let run = app
                    .launch_provider(
                        crate::provider::LaunchProviderRequest::new(
                            room.id(),
                            "dev-stub",
                            "dev-stub",
                            "default",
                            "dev-stub",
                        )
                        .with_agent_id(agent.id()),
                    )
                    .unwrap();
                app.update_provider_run_projection(run.clone());
                (agent.id().to_string(), run.id().to_string())
            };
            assert_code(
                request_as(
                    &target_router,
                    serde_json::json!({"CopyProviderAccountFromKernel":{
                        "provider":"claude", "account_profile":profile.profile_id, "operation_id":"receive-unverified",
                        "source_kernel_id":source.daemon_id,
                        "source_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&source.relay_public_key),
                        "replace":false
                    }}),
                    |caller| caller.metaagent_id = Some("unknown-copy-metaagent".into()),
                )
                .await,
                "provider_account_copy_unauthorized",
                canary,
            );
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Asker {
                KernelAgent,
                Metaagent,
                OwnerClient,
            }
            for (round, (asker, accept)) in [
                (Asker::KernelAgent, false),
                (Asker::Metaagent, true),
                (Asker::OwnerClient, true),
            ]
            .into_iter()
            .enumerate()
            {
                crate::secret::unlock_chariox_encrypted_vault(
                    &target_vault,
                    "fixture-pass",
                    crate::secret::VaultUnlockLease::KernelShutdown,
                )
                .unwrap();
                let receive = serde_json::json!({"CopyProviderAccountFromKernel":{
                    "provider":"claude", "account_profile":profile.profile_id, "operation_id":format!("receive-{round}"),
                    "source_kernel_id":source.daemon_id,
                    "source_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&source.relay_public_key),
                    "replace":false
                }});
                let router = target_router.clone();
                let request = receive.clone();
                let copy_agent_id = copy_agent_id.clone();
                let copy_run_id = copy_run_id.clone();
                let pending = tokio::spawn(async move {
                    request_as(&router, request, |caller| match asker {
                        Asker::KernelAgent => {
                            caller.caller_id = format!("reach:{copy_run_id}");
                            caller.connection_class =
                                Some(crate::local::KernelConnectionClass::KernelAgent);
                        }
                        Asker::Metaagent => caller.metaagent_id = Some(copy_agent_id),
                        Asker::OwnerClient => {}
                    })
                    .await
                });
                let decisions = async {
                    loop {
                        let response = source_request(
                            &target_router,
                            serde_json::json!({"SubscribeUserAppViews":{"wait_ms":0}}),
                        )
                        .await
                        .unwrap();
                        if let Some(interaction) = response["UserAppViewsChanged"]["interactions"]
                            .as_array()
                            .unwrap()
                            .first()
                        {
                            break interaction.clone();
                        }
                        sleep(Duration::from_millis(10)).await;
                    }
                };
                let result = if asker == Asker::OwnerClient {
                    tokio::select! {
                        interaction = decisions => panic!("the owner's own copy raised a decision: {interaction}"),
                        result = tokio::time::timeout(Duration::from_secs(10), pending) => {
                            result.expect("the owner's copy waits for no decision").unwrap()
                        }
                    }
                } else {
                    let interaction = tokio::time::timeout(Duration::from_secs(5), decisions)
                        .await
                        .expect("a copy asked by an agent needs the kernel-owned consent");
                    assert!(!interaction.to_string().contains(canary));
                    assert!(target_profiles
                        .list("local", Some("claude"))
                        .unwrap()
                        .iter()
                        .all(|p| !p.profile_id.starts_with("copy-")));
                    let answer = serde_json::json!({"AnswerUserDomainInteraction":{
                        "interaction_id":interaction["id"], "choice_id":if accept {"copy"} else {"cancel"}
                    }});
                    source_request(&target_router, answer).await.unwrap();
                    tokio::time::timeout(Duration::from_secs(10), pending)
                        .await
                        .unwrap()
                        .unwrap()
                };
                if !accept {
                    assert_code(result, "provider_account_copy_cancelled", canary);
                    assert!(target_profiles
                        .list("local", Some("claude"))
                        .unwrap()
                        .iter()
                        .all(|p| !p.profile_id.starts_with("copy-")));
                } else {
                    let copied = result.unwrap();
                    // "Ask every time": the install used the owner's unlock once.
                    assert!(
                        !crate::secret::chariox_encrypted_vault_status(&target_vault)
                            .unwrap()
                            .unlocked,
                        "the Vault is locked again after the copy"
                    );
                    let installed = copied["ProviderAccountCopied"]["receipt"]["account_profile"]
                        .as_str()
                        .unwrap();
                    assert_eq!(
                        target_profiles
                            .get("local", "claude", installed)
                            .unwrap()
                            .auth_state,
                        crate::account_profile::ProviderAccountAuthState::Authenticated
                    );
                    // The advised recovery's last step: the remote launch that was
                    // refused retries with the home account's native refresh-token
                    // login still on disk, and runs on the copied login. The launch
                    // carries the setup token, never the native refresh credential
                    // beside it (row 274). The copy
                    // sits under the worker's account owner `local`; the lease is
                    // owned by `local` or by the configured Cloud user, and a
                    // foreign Cloud user's lease never reaches it.
                    for (lease_owner, runs_on_copy) in [
                        ("local", true),
                        ("copy-owner", true),
                        ("another-owner", false),
                    ] {
                        let mut materialization = source_profiles
                            .export_materialization("local", "claude", &profile.profile_id)
                            .unwrap();
                        assert!(!materialization
                            .files
                            .iter()
                            .any(|file| file.relative_path == ".credentials.json"));
                        materialization.profile.owner_user_id = lease_owner.into();
                        let lease = RemoteLeaseRuntime::new(&mut *worker_app.lock().await)
                            .create_execution_lease(
                                &source.daemon_id,
                                "home-session",
                                "home-agent",
                                false,
                                lease_owner,
                            )
                            .unwrap();
                        let launch = target_router
                            .relay_ensure_remote_provider_account(
                                crate::transport::relay_peer::RemoteProviderAccountSyncContext {
                                    home_kernel_id: source.daemon_id.clone(),
                                    home_session_id: "home-session".into(),
                                    home_agent_id: "home-agent".into(),
                                    execution_lease_id: lease.id,
                                },
                                materialization,
                            )
                            .await;
                        if runs_on_copy {
                            let worker_profile = launch.unwrap_or_else(|error| {
                                panic!("a lease owned by `{lease_owner}` must run on the copied login: {error}")
                            });
                            assert_eq!(worker_profile.profile_id, installed);
                        } else {
                            let error =
                                launch.expect_err("a foreign Cloud user must not reach the copy");
                            assert!(error.to_string().contains("native Claude login"), "{error}");
                        }
                    }
                    let remaining = source_request(
                        &target_router,
                        serde_json::json!({"ListProviderAccountCopyOffers":{}}),
                    )
                    .await
                    .unwrap();
                    assert!(remaining["ProviderAccountCopyOffers"]["offers"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|offer| offer["account_profile"] != profile.profile_id));
                    let remove = serde_json::json!({"RemoveProviderAccountProfile":{
                        "provider":"claude", "account_profile":installed
                    }});
                    let locked = source_request(&target_router, remove.clone())
                        .await
                        .unwrap_err();
                    assert!(locked.to_string().to_lowercase().contains("vault"));
                    assert!(target_profiles.get("local", "claude", installed).is_ok());
                    crate::secret::unlock_chariox_encrypted_vault(
                        &target_vault,
                        "fixture-pass",
                        crate::secret::VaultUnlockLease::KernelShutdown,
                    )
                    .unwrap();
                    let handle = crate::provider::provider_account_credential_id(
                        "local", "claude", installed,
                    );
                    let secrets = crate::secret::RuntimeSecretService::with_vault_config(
                        Vec::new(),
                        &target.user_config.credential_vault,
                    )
                    .unwrap();
                    assert!(secrets.vault_slot_holds_value(&handle).unwrap());
                    source_request(&target_router, remove).await.unwrap();
                    assert!(target_profiles.get("local", "claude", installed).is_err());
                    assert!(!secrets.vault_slot_holds_value(&handle).unwrap());
                    assert!(!crate::provider::provider_account_credential_registered(
                        "local", "claude", installed,
                    )
                    .unwrap());
                    assert!(!target
                        .account_profile_registry_path()
                        .parent()
                        .unwrap()
                        .join("provider-accounts/local/claude")
                        .join(installed)
                        .exists());
                    let available = source_request(
                        &target_router,
                        serde_json::json!({"ListProviderAccountCopyOffers":{}}),
                    )
                    .await
                    .unwrap();
                    assert!(available["ProviderAccountCopyOffers"]["offers"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|offer| offer["account_profile"] == profile.profile_id));
                    assert_eq!(
                        std::fs::read(source.account_profile_registry_path()).unwrap(),
                        source_before
                    );
                    assert!(crate::provider::resolve_provider_account_credentials(
                        &source,
                        "local",
                        "claude",
                        &profile.profile_id
                    )
                    .is_ok());
                    assert_native_files_clean(&root.join("native-home"), canary);
                }
            }
            let _ = stop_target.send(true);
            let _ = stop_source.send(true);
            tokio::time::timeout(Duration::from_secs(5), target_task)
                .await
                .unwrap()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), source_task)
                .await
                .unwrap()
                .unwrap();
            let _ = stop_cloud.send(true);
            cloud_task.await.unwrap();
            let _ = stop_relay.send(());
            relay_task.await.unwrap();
            crate::secret::lock_chariox_encrypted_vault(&source_vault).unwrap();
            crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
            return;
        }
        if matches!(
            scenario,
            CopyScenario::RegistryAccess | CopyScenario::ChangedProfile
        ) {
            struct ReleaseVerifier(PathBuf);
            impl Drop for ReleaseVerifier {
                fn drop(&mut self) {
                    let _ = std::fs::remove_file(&self.0);
                }
            }
            let mut copying = request.clone();
            let changed_profile = if scenario == CopyScenario::ChangedProfile {
                let receipt = source_request(&source_router, request.clone())
                    .await
                    .unwrap();
                copying["CopyProviderAccountToKernel"]["operation_id"] = "profile-race".into();
                copying["CopyProviderAccountToKernel"]["replace"] = true.into();
                Some(
                    receipt["ProviderAccountCopied"]["receipt"]["account_profile"]
                        .as_str()
                        .unwrap()
                        .to_string(),
                )
            } else {
                None
            };
            let pause = root.join("pause");
            std::fs::write(&pause, b"pause").unwrap();
            let release = ReleaseVerifier(pause);
            let router = source_router.clone();
            let copy = tokio::spawn(async move { source_request(&router, copying).await });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !root.join("entered").exists() {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("copy must enter the paused official verifier");
            let profiles = target_profiles.clone();
            let mut concurrent = tokio::task::spawn_blocking(move || {
                if let Some(profile_id) = changed_profile {
                    return profiles
                        .rename("local", "claude", &profile_id, "Concurrent edit")
                        .unwrap();
                }
                let _ = profiles.list("local", Some("claude")).unwrap();
                let profile = profiles
                    .create_managed("local", "codex", "Unrelated")
                    .unwrap();
                profiles.get("local", "codex", &profile.profile_id).unwrap()
            });
            let progressed = tokio::time::timeout(Duration::from_secs(2), &mut concurrent).await;
            drop(release);
            let copied = copy.await.unwrap();
            let profile = match progressed {
                Ok(result) => result.unwrap(),
                Err(_) => {
                    concurrent.await.unwrap();
                    panic!("unrelated profile operations waited for Claude verification");
                }
            };
            if scenario == CopyScenario::ChangedProfile {
                assert_code(copied, "provider_account_copy_conflict", canary);
            } else {
                copied.unwrap();
            }
            assert_eq!(
                target_profiles
                    .get("local", &profile.provider, &profile.profile_id)
                    .unwrap(),
                profile,
                "publishing the copy must preserve concurrent registry writes"
            );
        }
        let denied_request: LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
        let mut denied_command =
            KernelCommand::from_local_request("foreign-owner", None, None, &denied_request);
        denied_command.caller.user_id = Some("another-owner".into());
        assert_code(
            source_router
                .dispatch(denied_command, denied_request)
                .await
                .map(|response| serde_json::to_value(response).unwrap()),
            "provider_account_copy_unauthorized",
            canary,
        );
        let result = source_request(&source_router, request.clone())
            .await
            .unwrap();
        assert!(!result.to_string().contains(canary));
        let target_id = result["ProviderAccountCopied"]["receipt"]["account_profile"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(target_id, profile.profile_id);
        if scenario != CopyScenario::Recipient {
            assert_eq!(
                crate::provider::provider_account_credential_issued_at_ms(
                    "local", "claude", &target_id
                )
                .unwrap(),
                Some(COPIED_TOKEN_ISSUED_AT_MS),
                "the copy keeps the day its token was issued, so its year ends on time"
            );
        }
        let target_handle =
            crate::provider::provider_account_credential_id("local", "claude", &target_id);
        assert_ne!(
            target_handle,
            crate::provider::provider_account_credential_id("local", "claude", &profile.profile_id)
        );
        let policy = crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get(&target_handle)
            .unwrap()
            .unwrap();
        assert_eq!(
            policy.allowed_uses,
            vec![crate::config::UserCredentialUse::Provider]
        );
        assert_eq!(
            policy.injection,
            crate::config::UserCredentialInjectionConfig::Provider
        );

        assert_eq!(
            target_profiles
                .get("local", "claude", &target_id)
                .unwrap()
                .auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );
        assert!(crate::provider::resolve_provider_account_credentials(
            &target, "local", "claude", &target_id
        )
        .unwrap()
        .iter()
        .any(|(_, value)| value == canary));
        let mut interrupted = request.clone();
        interrupted["CopyProviderAccountToKernel"]["account_profile"] =
            second.profile_id.clone().into();
        interrupted["CopyProviderAccountToKernel"]["operation_id"] = "interrupted-copy".into();
        let count = target_profiles.list("local", Some("claude")).unwrap().len();
        std::fs::write(root.join("interrupt"), b"interrupt").unwrap();
        assert_code(
            source_request(&source_router, interrupted.clone()).await,
            "provider_account_copy_install_failed",
            canary,
        );
        assert_eq!(
            target_profiles.list("local", Some("claude")).unwrap().len(),
            count,
            "failed publication exposed an authenticated profile"
        );
        std::fs::remove_dir(target.account_profile_registry_path()).unwrap();
        std::fs::rename(
            target
                .account_profile_registry_path()
                .with_extension("json.backup"),
            target.account_profile_registry_path(),
        )
        .unwrap();
        let mut changed_retry = interrupted.clone();
        changed_retry["CopyProviderAccountToKernel"]["account_profile"] =
            third.profile_id.clone().into();
        assert_code(
            source_request(&source_router, changed_retry).await,
            "provider_account_copy_conflict",
            canary,
        );
        assert!(
            source_request(&source_router, interrupted).await.is_ok(),
            "same operation must recover after Vault storage but before profile publication"
        );
        assert_eq!(
            source_request(&source_router, request.clone())
                .await
                .unwrap(),
            result,
            "lost acknowledgement retry must be idempotent"
        );
        request["CopyProviderAccountToKernel"]["operation_id"] = "copy-2".into();
        assert_code(
            source_request(&source_router, request.clone()).await,
            "provider_account_copy_conflict",
            canary,
        );
        request["CopyProviderAccountToKernel"]["replace"] = true.into();
        assert!(source_request(&source_router, request.clone())
            .await
            .is_ok());
        request["CopyProviderAccountToKernel"]["operation_id"] = "copy-3".into();
        std::fs::write(root.join("reject"), b"reject").unwrap();
        assert_code(
            source_request(&source_router, request.clone()).await,
            "provider_account_copy_rejected",
            canary,
        );
        std::fs::remove_file(root.join("reject")).unwrap();
        crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
        let locked_profiles_before = std::fs::read(target.account_profile_registry_path()).unwrap();
        let locked_credentials_before = std::fs::read(&target_vault).unwrap();
        let waiting = source_request(&source_router, request.clone()).await;
        assert_eq!(
            std::fs::read(target.account_profile_registry_path()).unwrap(),
            locked_profiles_before,
            "waiting cannot publish or mutate the target profile before unlock"
        );
        assert_eq!(
            std::fs::read(&target_vault).unwrap(),
            locked_credentials_before,
            "waiting cannot mutate the target credential before unlock"
        );
        assert!(
            waiting
                .as_ref()
                .is_ok_and(|reply| reply.get("ProviderAccountCopyWaiting").is_some()),
            "a locked receiver must return the account-copy waiting contract: {waiting:?}"
        );
        let waiting = waiting.unwrap();
        let wait = &waiting["ProviderAccountCopyWaiting"]["wait"];
        assert_eq!(wait["operation_id"], "copy-3");
        assert_eq!(wait["target_kernel_id"], target.daemon_id);
        assert_eq!(
            source_request(&source_router, request.clone())
                .await
                .unwrap(),
            waiting
        );
        let notices = |value: serde_json::Value| {
            value["CredentialVaultStatus"]["copy_unlock_requests"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        let read_vault = || {
            source_request(
                &target_router,
                serde_json::json!({"GetCredentialVaultStatus":null}),
            )
        };
        assert_eq!(notices(read_vault().await.unwrap()).len(), 1);
        let saved_cli = fake.with_extension("saved");
        if scenario == CopyScenario::RecoverableRetry {
            std::fs::rename(&fake, &saved_cli).unwrap();
        }
        let read_progress = || {
            source_request(
                &source_router,
                serde_json::json!({"ListProviderAccountProfiles":{}}),
            )
        };
        let progress = |value: serde_json::Value, op: &str| {
            value["ProviderAccountProfilesListed"]["copies"]
                .as_array()
                .and_then(|copies| {
                    copies
                        .iter()
                        .find(|copy| {
                            [
                                &copy["operation_id"],
                                &copy["wait"]["operation_id"],
                                &copy["receipt"]["operation_id"],
                            ]
                            .into_iter()
                            .any(|id| id == op)
                        })
                        .cloned()
                })
                .unwrap_or_default()
        };
        let direct_link = matches!(
            scenario,
            CopyScenario::DirectLinkEnds | CopyScenario::DirectLinkFinishes
        );
        if direct_link || scenario == CopyScenario::RecoverableRelay {
            let direct = Arc::clone(&source_state.read().await.peer_direct);
            if direct_link {
                tokio::time::timeout(Duration::from_secs(30), async {
                    while !direct.has_active_link(&target.daemon_id) {
                        sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .expect("both kernels must open a direct link");
            }
            stop_source.send(true).unwrap();
            tokio::time::timeout(Duration::from_secs(5), &mut source_task)
                .await
                .expect("the fixture source connector must disconnect")
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if registry
                        .read()
                        .await
                        .daemon_in_realm("copy-realm", &source.daemon_id)
                        .is_none()
                    {
                        break;
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the source peer must leave the relay");
            if scenario == CopyScenario::DirectLinkFinishes {
                source_request(&target_router, serde_json::json!({"UnlockCredentialVault": {
                    "passphrase": "fixture-pass", "duration":{"kind":"until_kernel_stops"}, "surface":"vault_window"
                }})).await.unwrap();
            }
            // Without the relay a direct link ends at its next renewal, and the next retry of the
            // copy reports it. The second on top is for doing both, not for waiting.
            let limit = if direct_link {
                PEER_DIRECT_RENEW_INTERVAL + COPY_RETRY_INTERVAL + Duration::from_secs(1)
            } else {
                Duration::from_secs(12)
            };
            tokio::time::timeout(limit, async {
                loop {
                    let copy = progress(read_progress().await.unwrap(), "copy-3");
                    if scenario == CopyScenario::DirectLinkFinishes {
                        assert_ne!(copy["status"], "failed", "{copy}");
                        if copy["status"] == "installed" {
                            break;
                        }
                    } else if copy["status"] == "failed" {
                        assert_eq!(copy["code"], "provider_account_copy_unavailable");
                        break;
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("the waiting copy must finish or report its disconnected relay");
            stop_source.send_replace(false);
            source_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
                source_router.clone(),
                source_state.clone(),
                stop_source.subscribe(),
                url.clone(),
                source.relay_token.clone().unwrap(),
            ));
            wait_for_copy_peer(registry.clone(), &source.daemon_id).await;
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if source_state.read().await.connected() {
                        break;
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the source must acknowledge its repaired relay connection");
            if scenario != CopyScenario::DirectLinkFinishes {
                let resumed = source_request(&source_router, request.clone())
                    .await
                    .expect("repair must let the SAME operation resume its original unlock wait");
                assert_eq!(resumed, waiting, "retry must preserve the original expiry");
                assert_eq!(notices(read_vault().await.unwrap()).len(), 1);
            }
        }
        source_request(&target_router, serde_json::json!({"UnlockCredentialVault": {
            "passphrase": "fixture-pass", "duration":{"kind":"until_kernel_stops"}, "surface":"vault_window"
        }})).await.unwrap();
        if scenario == CopyScenario::RecoverableRetry {
            tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    let copy = progress(read_progress().await.unwrap(), "copy-3");
                    if copy["status"] == "failed" {
                        assert_eq!(copy["code"], "provider_account_copy_cli_missing");
                        break;
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("the resumed copy must report the missing receiving CLI");
            let mut changed = request.clone();
            changed["CopyProviderAccountToKernel"]["replace"] = false.into();
            assert_code(
                source_request(&source_router, changed).await,
                "provider_account_copy_conflict",
                canary,
            );
            std::fs::rename(&saved_cli, &fake).unwrap();
            let (first, second) = tokio::join!(
                source_request(&source_router, request.clone()),
                source_request(&source_router, request.clone())
            );
            let installed =
                first.expect("repair must let the SAME operation retry reach the receiving kernel");
            assert_eq!(
                second.expect("a concurrent identical retry must settle the same operation"),
                installed
            );
            let receipt = &installed["ProviderAccountCopied"]["receipt"];
            assert_eq!(receipt["operation_id"], "copy-3");
            assert_eq!(receipt["account_profile"], target_id);
            let settled = progress(read_progress().await.unwrap(), "copy-3");
            assert_eq!(settled["status"], "installed");
            assert_eq!(settled["receipt"], *receipt);
            assert_eq!(
                source_request(&source_router, request.clone())
                    .await
                    .unwrap(),
                installed,
                "an installed retry must replay the same receipt"
            );
        } else {
            tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    let copy = progress(read_progress().await.unwrap(), "copy-3");
                    if copy["status"] == "installed" {
                        assert_eq!(copy["receipt"]["account_profile"], target_id);
                        break;
                    }
                    assert_ne!(copy["status"], "failed", "{copy}");
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("source must resume the copy after target unlock");
        }
        assert!(notices(read_vault().await.unwrap()).is_empty());
        assert!(source_request(&source_router, request.clone())
            .await
            .unwrap()
            .get("ProviderAccountCopied")
            .is_some());

        if matches!(
            scenario,
            CopyScenario::Serial | CopyScenario::RecoverableRetry | CopyScenario::RecoverableRelay
        ) {
            let mut cancel_copy = request.clone();
            cancel_copy["CopyProviderAccountToKernel"]["operation_id"] = "copy-cancelled".into();
            crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
            assert!(source_request(&source_router, cancel_copy.clone())
                .await
                .unwrap()
                .get("ProviderAccountCopyWaiting")
                .is_some());
            let notice = notices(read_vault().await.unwrap())
                .pop()
                .expect("target has an unlock request");
            source_request(
                &target_router,
                serde_json::json!({"AnswerUserDomainInteraction":{
                    "interaction_id": notice["interaction_id"], "choice_id":"cancel"
                }}),
            )
            .await
            .unwrap();
            tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    let copy = progress(read_progress().await.unwrap(), "copy-cancelled");
                    if copy["status"] == "failed" {
                        assert_eq!(copy["code"], "provider_account_copy_cancelled");
                        break;
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("target cancel must stop the source retry");
            assert!(notices(read_vault().await.unwrap()).is_empty());
            assert_code(
                source_request(&source_router, cancel_copy.clone()).await,
                "provider_account_copy_cancelled",
                canary,
            );
            source_request(&target_router, serde_json::json!({"UnlockCredentialVault": {
                "passphrase": "fixture-pass", "duration":{"kind":"until_kernel_stops"}, "surface":"vault_window"
            }})).await.unwrap();
            if matches!(
                scenario,
                CopyScenario::RecoverableRetry | CopyScenario::RecoverableRelay
            ) {
                let (observer, mut observations) = tokio::sync::mpsc::unbounded_channel();
                target_state
                    .write()
                    .await
                    .test_set_authenticated_peer_request_observer(observer);
                let retry = tokio::time::timeout(
                    Duration::from_secs(2),
                    source_request(&source_router, cancel_copy),
                )
                .await
                .expect("a cancelled copy must settle without contacting the target again");
                target_state
                    .write()
                    .await
                    .test_clear_authenticated_peer_request_observer();
                assert_code(retry, "provider_account_copy_cancelled", canary);
                assert!(
                    matches!(
                        observations.try_recv(),
                        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
                            | Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
                    ),
                    "unlocking after cancellation must not send another copy"
                );
            }
        }
        // Target admission also sees authenticated wrong-owner/realm and forged binding cases.
        let base_binding = serde_json::json!({
            "operation_id":"direct-peer", "provider":"claude", "source_profile_id":profile.profile_id,
            "source_kernel_id":source.daemon_id, "target_kernel_id":target.daemon_id,
            "source_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&source.relay_public_key),
            "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key), "replace":true
        });
        for case in [
            "owner",
            "realm",
            "target-key",
            "source-key",
            "target-id",
            "unbound",
            "expired",
        ] {
            let mut binding = base_binding.clone();
            let mut identity = chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "copy-realm".into(),
                subject: source.daemon_id.clone(),
                subject_kind: RelaySubjectKind::Kernel,
                expires_at_ms: crate::session::unix_epoch_ms() + 3_600_000,
                token_id: Some("fixture".into()),
                user_id: Some("copy-owner".into()),
                public_key_thumbprint: Some(
                    crate::runtime::terminal_pairings::public_key_thumbprint(
                        &source.relay_public_key,
                    ),
                ),
            };
            match case {
                "owner" => identity.user_id = Some("another-owner".into()),
                "realm" => identity.realm_id = "another-realm".into(),
                "target-key" => binding["target_key_thumbprint"] = "c".repeat(64).into(),
                "source-key" => binding["source_key_thumbprint"] = "c".repeat(64).into(),
                "target-id" => binding["target_kernel_id"] = "another-target".into(),
                "unbound" => identity.public_key_thumbprint = None,
                "expired" => identity.expires_at_ms = 1,
                _ => unreachable!(),
            }
            let peer:RelayPeerRequest=serde_json::from_value(serde_json::json!({"kind":"install_provider_account_copy","binding":binding,"credential":canary})).unwrap();
            assert!(!format!("{peer:?}").contains(canary));
            let response=crate::transport::relay_client::peer_requests::send_authenticated_peer_request_for_test(
                &target_router,&Arc::new(RwLock::new(RelayClientState::default())),
                &source.daemon_id,identity,&source.relay_private_key,&target.relay_public_key,peer).await;
            let public = match response {
                Ok(response) => serde_json::to_value(response).unwrap(),
                Err(error) => serde_json::to_value(error).unwrap(),
            };
            assert!(!public.to_string().contains(canary));
            assert!(
                public.to_string().contains("unauthorized"),
                "case {case}: {public}"
            );
        }
        omit_target.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_code(
            source_request(&source_router, request.clone()).await,
            "provider_account_copy_unauthorized",
            canary,
        );
        omit_target.store(false, std::sync::atomic::Ordering::SeqCst);
        let good = request.clone();
        request["CopyProviderAccountToKernel"]["target_key_thumbprint"] = "c".repeat(64).into();
        assert_code(
            source_request(&source_router, request).await,
            "provider_account_copy_unauthorized",
            canary,
        );
        let mut missing = good.clone();
        missing["CopyProviderAccountToKernel"]["account_profile"] = "missing".into();
        assert_code(
            source_request(&source_router, missing).await,
            "provider_account_copy_profile",
            canary,
        );
        assert_eq!(
            std::fs::read(source.account_profile_registry_path()).unwrap(),
            source_before,
            "copy changed source/default/observation"
        );
        assert!(crate::provider::resolve_provider_account_credentials(
            &source,
            "local",
            "claude",
            &profile.profile_id
        )
        .unwrap()
        .iter()
        .any(|(_, value)| value == canary));
        assert_native_files_clean(
            &source
                .private_runtime_state_root()
                .join("provider-accounts"),
            canary,
        );
        assert_native_files_clean(
            &target
                .private_runtime_state_root()
                .join("provider-accounts"),
            canary,
        );
        assert_native_files_clean(&root.join("logs"), canary);
        for config in [&source, &target] {
            assert_native_files_clean(
                &config.private_runtime_state_root().join("sessions"),
                canary,
            );
            for entry in std::fs::read_dir(config.private_runtime_state_root()).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file()
                    && path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("history.db")
                {
                    assert!(
                        !std::fs::read(path)
                            .unwrap()
                            .windows(canary.len())
                            .any(|bytes| bytes == canary.as_bytes()),
                        "credential reached operational history"
                    );
                }
            }
        }

        if scenario == CopyScenario::Bidirectional {
            let mut request = good.clone();
            request["CopyProviderAccountToKernel"]["operation_id"] = "bidirectional-copy".into();
            request["CopyProviderAccountToKernel"]["replace"] = true.into();
            let reverse_profile = target_profiles
                .create_managed("local", "claude", "Reverse source")
                .unwrap();
            crate::provider::store_provider_account_credential(
                &target,
                "local",
                "claude",
                &reverse_profile.profile_id,
                canary,
                false,
            )
            .unwrap();
            target_profiles
                .update_observation(
                    "local",
                    "claude",
                    &reverse_profile.profile_id,
                    crate::account_profile::ProviderAccountAuthState::Authenticated,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            let reverse = serde_json::json!({"CopyProviderAccountToKernel":{
                "provider":"claude", "account_profile":reverse_profile.profile_id,
                "operation_id":"reverse-copy", "target_kernel_id":source.daemon_id,
                "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&source.relay_public_key),
                "replace":false
            }});
            let (source_observer, mut source_observations) = tokio::sync::mpsc::unbounded_channel();
            let (target_observer, mut target_observations) = tokio::sync::mpsc::unbounded_channel();
            source_state
                .write()
                .await
                .test_set_authenticated_peer_request_observer(source_observer);
            target_state
                .write()
                .await
                .test_set_authenticated_peer_request_observer(target_observer);
            let forward_request = request.clone();
            let forward_router = source_router.clone();
            let mut forward =
                tokio::spawn(async move { source_request(&forward_router, forward_request).await });
            let reverse_request = reverse.clone();
            let reverse_router = target_router.clone();
            let mut backward =
                tokio::spawn(async move { source_request(&reverse_router, reverse_request).await });
            use super::super::connection_state::TestPeerRequestObservation;
            let releases = tokio::time::timeout(Duration::from_secs(5), async {
                let Some(TestPeerRequestObservation::InstallProviderAccountCopy {
                    operation_id,
                    release: source_release,
                }) = source_observations.recv().await
                else {
                    panic!("reverse copy did not reach authenticated encrypted admission");
                };
                assert_eq!(operation_id, "reverse-copy");
                let Some(TestPeerRequestObservation::InstallProviderAccountCopy {
                    operation_id,
                    release: target_release,
                }) = target_observations.recv().await
                else {
                    panic!("forward copy did not reach authenticated encrypted admission");
                };
                assert_eq!(operation_id, "bidirectional-copy");
                (source_release, target_release)
            })
            .await
            .expect(
                "both source kernels must resolve credentials and send their encrypted requests",
            );
            source_state
                .write()
                .await
                .test_clear_authenticated_peer_request_observer();
            target_state
                .write()
                .await
                .test_clear_authenticated_peer_request_observer();
            // Both requests have left their source and reached the peer, so neither
            // target mutation may depend on its source's outstanding round trip.
            let _ = releases.0.send(());
            let _ = releases.1.send(());
            let completed = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(&mut forward, &mut backward)
            })
            .await;
            let (forward, backward) = match completed {
                Ok(results) => results,
                Err(_) => {
                    forward.abort();
                    backward.abort();
                    let _ = forward.await;
                    let _ = backward.await;
                    panic!(
                        "bidirectional copies held their source Vaults across the peer round trip"
                    );
                }
            };
            let forward = forward.unwrap().unwrap();
            let backward = backward.unwrap().unwrap();
            assert!(!forward.to_string().contains(canary));
            assert!(!backward.to_string().contains(canary));
            assert_eq!(
                source_request(&source_router, request.clone())
                    .await
                    .unwrap(),
                forward
            );
            assert_eq!(
                source_request(&target_router, reverse).await.unwrap(),
                backward
            );
        }
        if scenario == CopyScenario::Serial {
            codex::check_native_copy(
                &root,
                &target,
                &source_router,
                &target_router,
                &source_profiles,
                &target_profiles,
            )
            .await;
        }
        if scenario == CopyScenario::RentedReceiver {
            opencode::check_machine_enrolled_receiver_pulls(
                &root,
                &target,
                &source,
                &source_router,
                &target_router,
                &source_profiles,
                &target_profiles,
            )
            .await;
        }
        if scenario == CopyScenario::Serial {
            opencode::check_opencode_copy(
                &root,
                &target,
                &source_router,
                &source_profiles,
                &target_profiles,
            )
            .await;
        }
        let _ = stop_target.send(true);
        tokio::time::timeout(Duration::from_secs(5), target_task)
            .await
            .unwrap()
            .unwrap();
        assert_code(
            source_request(&source_router, good).await,
            "provider_account_copy_unavailable",
            canary,
        );
        let _ = stop_source.send(true);
        tokio::time::timeout(Duration::from_secs(5), source_task)
            .await
            .unwrap()
            .unwrap();
        let _ = stop_cloud.send(true);
        cloud_task.await.unwrap();
        let _ = stop_relay.send(());
        relay_task.await.unwrap();
        crate::secret::lock_chariox_encrypted_vault(&source_vault).unwrap();
        crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
    };
    if scenario == CopyScenario::SourceExpiredReceipt {
        std::thread::Builder::new()
            .name("review1830-source-copy".into())
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(drill())
            })
            .unwrap()
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    } else {
        run_async_with_large_test_stack("account-copy", drill);
    }
}

#[test]
fn account_copy_encrypted_target_entry_point_requires_same_owner() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("account-copy-peer-entry", || async {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let _restore = Environment(vec![("HOME", std::env::var_os("HOME"))]);
        std::env::set_var("HOME", root.join("native-home"));
        let source = config(&root, "source");
        let target = config(&root, "target");
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(DaemonApp::bootstrap(target.clone()).unwrap())),
            16,
        ));
        let canary = "synthetic-encrypted-account-copy-canary";
        let request = serde_json::json!({"kind":"install_provider_account_copy","binding":{
            "operation_id":"wrong-owner", "provider":"claude", "source_profile_id":"work-exact",
            "source_kernel_id":source.daemon_id,"target_kernel_id":target.daemon_id,
            "source_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&source.relay_public_key),
            "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&target.relay_public_key),"replace":false
        },"credential":canary});
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &source.relay_private_key,
            &target.relay_public_key,
            &serde_json::to_vec(&request).unwrap(),
        )
        .unwrap();
        let identity = chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "copy-realm".into(),
            subject: source.daemon_id.clone(),
            subject_kind: RelaySubjectKind::Kernel,
            expires_at_ms: crate::session::unix_epoch_ms() + 60000,
            token_id: Some("fixture".into()),
            user_id: Some("another-owner".into()),
            public_key_thumbprint: Some(crate::runtime::terminal_pairings::public_key_thumbprint(
                &source.relay_public_key,
            )),
        };
        let result = crate::transport::relay_client::peer_requests::handle_daemon_peer_request(
            &router,
            &Arc::new(RwLock::new(RelayClientState::default())),
            &source.daemon_id,
            Some(identity),
            encrypted,
        )
        .await;
        let public = if let Some(error) = result.error {
            serde_json::to_value(error).unwrap()
        } else {
            let decrypted = relay_crypto::decrypt_payload_for_private_key(
                &source.relay_private_key,
                &result.encrypted_response.unwrap(),
            )
            .unwrap();
            serde_json::from_slice::<serde_json::Value>(&decrypted.plaintext).unwrap()
        };
        assert!(!public.to_string().contains(canary));
        assert_eq!(
            public["code"], "provider_account_copy_unauthorized",
            "MP-11 account copy must reach its same-owner encrypted admission boundary"
        );
    });
}

/// A login made after the kernel connected is offered to the owner's other
/// kernels with no reconnect: the connector republishes its registration
/// when the profile registry changes.
#[test]
fn a_login_added_after_connect_is_published_to_the_relay() {
    run_async_with_large_test_stack("account-late-login", move || async move {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let mut source = config(&root, "late-source");
        let verifier = ScopedTokenVerifier::new(
            BTreeMap::from([(source.relay_token.clone().unwrap(), claim(&source))]),
            None,
        );
        let relay = RelayServer::with_auth_verifier(
            RelayConfig {
                host: "127.0.0.1".into(),
                port: 0,
                shared_token: None,
            },
            RelayAuthVerifier::ScopedToken(verifier),
        );
        let listener = relay.bind_listener().await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let registry = relay.registry();
        let (stop_relay, stopped_relay) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            relay
                .run_listener_until(listener, async {
                    let _ = stopped_relay.await;
                })
                .await
                .unwrap();
        });
        source.relay_url = Some(url.clone());
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(source.clone()).unwrap()));
        let state = app.lock().await.relay_client_state();
        let profiles = app.lock().await.provider_account_profile_registry().clone();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 16));
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            router,
            state,
            stopped,
            url,
            source.relay_token.clone().unwrap(),
        ));
        wait_for_copy_peer(registry.clone(), &source.daemon_id).await;
        let published = |registry: Arc<RwLock<chariox_relay::server::RelayRegistry>>| {
            let daemon_id = source.daemon_id.clone();
            async move {
                registry
                    .read()
                    .await
                    .daemon_in_realm("copy-realm", &daemon_id)
                    .map(|registration| {
                        registration
                            .provider_accounts
                            .iter()
                            .any(|account| account.alias.as_deref() == Some("Added later"))
                    })
                    .unwrap()
            }
        };
        assert!(!published(registry.clone()).await);
        profiles
            .create_managed("local", "claude", "Added later")
            .unwrap();
        let seen = tokio::time::timeout(Duration::from_secs(5), async {
            while !published(registry.clone()).await {
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        assert!(
            seen.is_ok(),
            "the login created after the kernel connected must reach the relay without a reconnect"
        );
        let _ = stop.send(true);
        let _ = task.await;
        let _ = stop_relay.send(());
        let _ = relay_task.await;
    });
}

/// Review 6213161572 P2 #2 + P3 #4: real `CopyProviderAccountFromKernel` and
/// `CopyProviderAccountToKernel` entry points over an authenticated encrypted relay.
/// 1. When a pulling target receives `provider_account_copy_peer_newer` from an older
///    source kernel, it advises updating the source kernel (not this kernel).
/// 2. When a pushing source receives an undecodable newer-release reply from a target
///    kernel, it reports `provider_account_copy_peer_newer` advising to update this kernel.
#[test]
fn account_copy_pull_and_push_newer_peer_decode_refusals_through_encrypted_relay() {
    crate::test_support::isolated_env_test!();
    run_copy_with_another_release(
        "account-copy-newer-peer-relay",
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION + 5,
    );
}

/// v0.1.1 and v0.1.2 answer the probe with 481. A borrowed agent there starts only once its
/// account is copied; 480 is still refused, before anything is sent.
#[test]
fn an_account_is_copied_to_a_machine_that_was_not_updated_yet() {
    crate::test_support::isolated_env_test!();
    run_copy_with_another_release("account-copy-installed-peer-relay", 481);
}

fn run_copy_with_another_release(name: &'static str, peer_protocol: u32) {
    run_async_with_large_test_stack(name, move || async move {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let mut local = config(&root, "local-kernel");
        let peer_cfg = config(&root, "remote-peer");
        let offered_profile = "source-claude-profile";

        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        local.cloud_relay.as_mut().unwrap().api_url = cloud_url;
        let peers_json: Vec<_> = [&local, &peer_cfg]
            .into_iter()
            .map(|cfg| {
                serde_json::json!({
                    "targetId": cfg.daemon_id,
                    "peer": {
                        "relayRealmId": "copy-realm",
                        "machineId": cfg.host_machine_id,
                        "kernelId": cfg.daemon_id,
                        "relayPublicKey": cfg.relay_public_key,
                        "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&cfg.relay_public_key),
                    }
                })
            })
            .collect();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _ = stopped_cloud.changed() => break,
                    accepted = cloud.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let mut buf = [0u8; 4096];
                        let _ = socket.read(&mut buf).await.unwrap();
                        let body = serde_json::json!({ "peers": peers_json }).to_string();
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        socket.write_all(reply.as_bytes()).await.unwrap();
                    }
                }
            }
        });

        let verifier = ScopedTokenVerifier::new(
            BTreeMap::from([
                (local.relay_token.clone().unwrap(), claim(&local)),
                (peer_cfg.relay_token.clone().unwrap(), claim(&peer_cfg)),
            ]),
            None,
        );
        let relay = RelayServer::with_auth_verifier(
            RelayConfig {
                host: "127.0.0.1".into(),
                port: 0,
                shared_token: None,
            },
            RelayAuthVerifier::ScopedToken(verifier),
        );
        let listener = relay.bind_listener().await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let registry = relay.registry();
        let (stop_relay, stopped_relay) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            relay
                .run_listener_until(listener, async {
                    let _ = stopped_relay.await;
                })
                .await
                .unwrap();
        });

        local.relay_url = Some(url.clone());
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(local.clone()).unwrap()));
        let local_state = app.lock().await.relay_client_state();
        let local_profiles = app.lock().await.provider_account_profile_registry().clone();
        let local_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 16));
        let local_vault = PathBuf::from(&local.user_config.credential_vault.path);
        crate::secret::unlock_chariox_encrypted_vault(
            &local_vault,
            "fixture-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let local_source_profile = local_profiles
            .create_managed("local", "claude", "Local Claude")
            .unwrap();
        let canary = "sk-ant-oat01-SYNTHETIC-newer-peer-relay-canary";
        crate::provider::store_provider_account_credential(
            &local,
            "local",
            "claude",
            &local_source_profile.profile_id,
            canary,
            false,
        )
        .unwrap();
        local_profiles
            .update_observation(
                "local",
                "claude",
                &local_source_profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                Some("local@example.invalid".into()),
                None,
                None,
                None,
            )
            .unwrap();

        let (stop_local, stopped_local) = watch::channel(false);
        let local_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            local_router.clone(),
            local_state.clone(),
            stopped_local,
            url.clone(),
            local.relay_token.clone().unwrap(),
        ));

        let newer = peer_protocol > crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
        let answered_protocol = Arc::new(std::sync::atomic::AtomicU32::new(peer_protocol));
        let installs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (peer_answers, peer_installs) = (answered_protocol.clone(), installs.clone());
        let (stop_peer, mut stopped_peer) = watch::channel(false);
        let peer_url = url.clone();
        let peer_for_task = peer_cfg.clone();
        let peer_task = tokio::spawn(async move {
            let (mut socket, handshake) = connect_async(&peer_url).await.unwrap();
            let registration = chariox_relay::protocol::DaemonRegistration {
                auth_token: peer_for_task.relay_token.clone().unwrap(),
                daemon_id: peer_for_task.daemon_id.clone(),
                machine_id: peer_for_task.host_machine_id.clone(),
                machine_alias: None,
                os_machine_name: None,
                machine_name_chosen: false,
                os_name: Some(peer_for_task.os_name.clone()),
                kernel_started_at_ms: crate::session::unix_epoch_ms(),
                daemon_alias: None,
                kernel_alias: Some("peer-kernel".into()),
                public_key: peer_for_task.relay_public_key.clone(),
                capabilities: vec![
                    "kernel_websocket".into(),
                    "relay_peer_transport".into(),
                    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_CAPABILITY.into(),
                    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_PULL_CAPABILITY.into(),
                ],
                available_providers: vec!["claude".into()],
                provider_accounts: vec![chariox_relay::protocol::RelayProviderAccountSummary {
                    copyable: true,
                    provider: "claude".into(),
                    state: "authenticated".into(),
                    auth_type: None,
                    account_id: Some(offered_profile.into()),
                    email: Some("peer@example.invalid".into()),
                    organization_id: None,
                    organization_name: None,
                    subscription_type: None,
                    alias: Some("Peer Claude".into()),
                }],
                accepting_remote_leases: false,
                leased_agent_count: 0,
                local_session_count: 0,
                local_protocol: Some(chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL),
            };
            socket
                .send(Message::Text(
                    serde_json::to_string(
                        &crate::transport::relay_socket_connect::daemon_register(
                            &peer_url,
                            &handshake,
                            registration,
                            &peer_for_task.relay_private_key,
                        )
                        .unwrap(),
                    )
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();
            loop {
                tokio::select! {
                    _ = stopped_peer.changed() => {
                        let _ = socket.close(None).await;
                        break;
                    }
                    message = socket.next() => {
                        let Some(Ok(Message::Text(text))) = message else { continue; };
                        let Ok(RelayEnvelope::DaemonIncomingPeerRequest {
                            relay_request_id,
                            encrypted_request,
                            ..
                        }) = serde_json::from_str(&text) else {
                            continue;
                        };
                        let decrypted = relay_crypto::decrypt_payload_for_private_key(
                            &peer_for_task.relay_private_key,
                            &encrypted_request,
                        )
                        .unwrap();
                        let req: RelayPeerRequest =
                            crate::transport::relay_peer::open_peer_plaintext(&decrypted.plaintext)
                                .unwrap();
                        let plaintext = match req {
                            RelayPeerRequest::RequestProviderAccountCopy { .. } => {
                                crate::transport::relay_peer::seal_peer_plaintext(
                                    &RelayPeerResponse::ProviderAccountCopyFailed {
                                        code: crate::provider_account_copy::PEER_RESPONSE_UNREADABLE
                                            .into(),
                                    },
                                )
                                .unwrap()
                            }
                            RelayPeerRequest::Ping { value } => {
                                crate::transport::relay_peer::seal_peer_plaintext(
                                    &RelayPeerResponse::Pong {
                                        value,
                                        daemon_id: peer_for_task.daemon_id.clone(),
                                        relay_peer_protocol_version: Some(
                                            peer_answers.load(std::sync::atomic::Ordering::SeqCst),
                                        ),
                                    },
                                )
                                .unwrap()
                            }
                            RelayPeerRequest::ReadProviderAccountCopyReceipt { .. } if !newer => {
                                crate::transport::relay_peer::seal_peer_plaintext(
                                    &RelayPeerResponse::ProviderAccountCopyReceiptRead {
                                        receipt: None,
                                    },
                                )
                                .unwrap()
                            }
                            RelayPeerRequest::InstallProviderAccountCopy { binding, .. } if !newer => {
                                peer_installs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                crate::transport::relay_peer::seal_peer_plaintext(
                                    &RelayPeerResponse::ProviderAccountCopyInstalled {
                                        receipt: crate::provider_account_copy::ProviderAccountCopyReceipt::installed(&binding),
                                    },
                                )
                                .unwrap()
                            }
                            _ => crate::transport::relay_peer::seal_peer_plaintext(
                                &serde_json::json!({
                                    "FutureProviderAccountCopyStatus": { "reason": "target_vault_locked" }
                                }),
                            )
                            .unwrap(),
                        };
                        let encrypted_response = Some(
                            relay_crypto::encrypt_payload_for_peer(
                                &peer_for_task.relay_private_key,
                                &decrypted.sender_public_key,
                                &plaintext,
                            )
                            .unwrap(),
                        );
                        socket
                            .send(Message::Text(
                                serde_json::to_string(&RelayEnvelope::DaemonIncomingPeerResponse {
                                    relay_request_id,
                                    encrypted_response,
                                    error: None,
                                })
                                .unwrap()
                                .into(),
                            ))
                            .await
                            .unwrap();
                    }
                }
            }
        });

        wait_until_connected(&local_state).await;
        wait_for_copy_peer(registry.clone(), &peer_cfg.daemon_id).await;

        let peer_thumb =
            crate::runtime::terminal_pairings::public_key_thumbprint(&peer_cfg.relay_public_key);

        if !newer {
            let push = |operation: &'static str| {
                source_request(
                    &local_router,
                    serde_json::json!({
                        "CopyProviderAccountToKernel": {
                            "provider": "claude",
                            "account_profile": local_source_profile.profile_id,
                            "operation_id": operation,
                            "target_kernel_id": peer_cfg.daemon_id,
                            "target_key_thumbprint": peer_thumb,
                            "replace": false,
                        }
                    }),
                )
            };
            push("push-target-installed")
                .await
                .expect("the account reaches a machine that was not updated yet");
            assert_eq!(installs.load(std::sync::atomic::Ordering::SeqCst), 1);

            answered_protocol.store(480, std::sync::atomic::Ordering::SeqCst);
            let too_old = push("push-target-too-old")
                .await
                .expect_err("a machine that is really too old is refused");
            let public = crate::transport::kernel_protocol::map_kernel_error(&too_old);
            assert_eq!(public.code, "provider_account_copy_unsupported");
            assert!(
                public
                    .message
                    .contains("480, which is older than the required 481"),
                "{}",
                public.message
            );
            assert_eq!(installs.load(std::sync::atomic::Ordering::SeqCst), 1);
        } else {
            // 1. Pull copy from an older source that could not decode this newer kernel's reply.
            let pull_err = source_request(
                &local_router,
                serde_json::json!({
                    "CopyProviderAccountFromKernel": {
                        "provider": "claude",
                        "account_profile": offered_profile,
                        "operation_id": "pull-source-older-decode",
                        "source_kernel_id": peer_cfg.daemon_id,
                        "source_key_thumbprint": peer_thumb,
                        "replace": false,
                    }
                }),
            )
            .await
            .expect_err("pull copy must refuse when older source reports peer_newer");
            let pull_public = crate::transport::kernel_protocol::map_kernel_error(&pull_err);
            assert_eq!(pull_public.code, "provider_account_copy_unsupported");
            assert!(!pull_public.retryable);
            assert!(
                pull_public.message.contains("source kernel")
                    && pull_public.message.contains("update the source kernel")
                    && !pull_public.message.contains("update this kernel"),
                "pull-copy refusal must advise updating the source kernel, got: {}",
                pull_public.message
            );
            assert!(!format!("{pull_err:?} {pull_public:?}").contains(canary));

            // 2. Push copy to a newer target that answers with an undecodable future payload.
            let push_err = source_request(
                &local_router,
                serde_json::json!({
                    "CopyProviderAccountToKernel": {
                        "provider": "claude",
                        "account_profile": local_source_profile.profile_id,
                        "operation_id": "push-target-newer-decode",
                        "target_kernel_id": peer_cfg.daemon_id,
                        "target_key_thumbprint": peer_thumb,
                        "replace": false,
                    }
                }),
            )
            .await
            .expect_err("push copy must refuse with newer-release decode error");
            let push_public = crate::transport::kernel_protocol::map_kernel_error(&push_err);
            assert_eq!(
                push_public.code,
                crate::provider_account_copy::PEER_RESPONSE_UNREADABLE
            );
            assert!(!push_public.retryable);
            assert!(
            push_public.message.contains("newer Chariox release")
                && push_public
                    .message
                    .contains(&peer_protocol.to_string())
                && push_public.message.contains("update this kernel")
                && !push_public
                    .message
                    .to_ascii_lowercase()
                    .contains("unavailable"),
            "push-copy decode refusal must name newer release and updating this kernel, got: {}",
            push_public.message
        );
            assert!(!format!("{push_err:?} {push_public:?}").contains(canary));
        }

        crate::secret::lock_chariox_encrypted_vault(&local_vault).unwrap();
        let _ = stop_peer.send(true);
        let _ = peer_task.await;
        let _ = stop_local.send(true);
        let _ = local_task.await;
        let _ = stop_cloud.send(true);
        let _ = cloud_task.await;
        let _ = stop_relay.send(());
        let _ = relay_task.await;
    });
}

/// Row 1834: a copy asked for before this machine is connected names the connection, not a missing account.
#[test]
fn a_copy_asked_for_before_this_machine_is_connected_says_so() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("account-copy-not-connected", move || async move {
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let local = config(&root, "local-kernel");
        let peer = config(&root, "remote-peer");
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(local).unwrap()));
        let router = CommandRouter::with_interactive_capacity_from_app(app, 16);
        let refused = source_request(
            &router,
            serde_json::json!({
                "CopyProviderAccountFromKernel": {
                    "provider": "claude",
                    "account_profile": "source-claude-profile",
                    "operation_id": "pull-before-connected",
                    "source_kernel_id": peer.daemon_id,
                    "source_key_thumbprint":
                        crate::runtime::terminal_pairings::public_key_thumbprint(&peer.relay_public_key),
                    "replace": false,
                }
            }),
        )
        .await
        .expect_err("nothing can be copied before this machine is connected");
        let public = crate::transport::kernel_protocol::map_kernel_error(&refused);
        assert_eq!(public.code, "provider_account_copy_unavailable");
        assert!(public.retryable);
        assert!(
            public.message.contains("This machine is not connected"),
            "{}",
            public.message
        );
    });
}

/// Row 1003: multiple kernels on the same host (e.g. `ns3042610`) all report the same raw OS
/// hostname on the relay (`kernel_alias: "ns3042610"`). `ListProviderAccountCopyOffers` must use
/// Cloud's full disambiguated peer `label` (e.g. `ns3042610-2`, `ns3042610-5`, and the local
/// kernel's own `ns3042610-6`) so two `antigravity-1` entries never look identical.
#[test]
fn row1003_copy_offers_name_each_kernel_machine_in_full() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row1003-copy-offer-full-machine-name", move || async move {
        let _relay = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());
        let shared_machine_id = "machine-ns3042610";

        let mut local = config(&root, "kernel-local-6");
        local.host_machine_id = shared_machine_id.into();
        local.machine_name_for_tests = Some("ns3042610".into());
        local.cloud_relay.as_mut().unwrap().machine_id = Some(shared_machine_id.into());

        let mut peer_a = config(&root, "kernel-peer-2");
        peer_a.host_machine_id = shared_machine_id.into();
        peer_a.machine_name_for_tests = Some("ns3042610".into());

        let mut peer_b = config(&root, "kernel-peer-5");
        peer_b.host_machine_id = shared_machine_id.into();
        peer_b.machine_name_for_tests = Some("ns3042610".into());

        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        local.cloud_relay.as_mut().unwrap().api_url = cloud_url;

        let peers_json: Vec<_> = [
            (&local, "ns3042610-6"),
            (&peer_a, "ns3042610-2"),
            (&peer_b, "ns3042610-5"),
        ]
        .into_iter()
        .map(|(cfg, full_label)| {
            serde_json::json!({
                "targetId": cfg.daemon_id,
                "label": full_label,
                "peer": {
                    "relayRealmId": "copy-realm",
                    "machineId": cfg.host_machine_id,
                    "kernelId": cfg.daemon_id,
                    "relayPublicKey": cfg.relay_public_key,
                    "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&cfg.relay_public_key),
                }
            })
        })
        .collect();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _ = stopped_cloud.changed() => break,
                    accepted = cloud.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let mut buf = [0u8; 4096];
                        let _ = socket.read(&mut buf).await.unwrap();
                        let body = serde_json::json!({ "peers": peers_json }).to_string();
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        socket.write_all(reply.as_bytes()).await.unwrap();
                    }
                }
            }
        });

        let verifier = ScopedTokenVerifier::new(
            BTreeMap::from([
                (local.relay_token.clone().unwrap(), claim(&local)),
                (peer_a.relay_token.clone().unwrap(), claim(&peer_a)),
                (peer_b.relay_token.clone().unwrap(), claim(&peer_b)),
            ]),
            None,
        );
        let relay = RelayServer::with_auth_verifier(
            RelayConfig {
                host: "127.0.0.1".into(),
                port: 0,
                shared_token: None,
            },
            RelayAuthVerifier::ScopedToken(verifier),
        );
        let listener = relay.bind_listener().await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let registry = relay.registry();
        let (stop_relay, stopped_relay) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            relay
                .run_listener_until(listener, async {
                    let _ = stopped_relay.await;
                })
                .await
                .unwrap();
        });

        local.relay_url = Some(url.clone());
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(local.clone()).unwrap()));
        let local_state = app.lock().await.relay_client_state();
        let local_profiles = app.lock().await.provider_account_profile_registry().clone();
        let local_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 16));
        let local_agy = local_profiles
            .create_managed("local", "antigravity", "antigravity-local")
            .unwrap();
        local_profiles
            .update_observation(
                "local",
                "antigravity",
                &local_agy.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                Some("local-agy@example.invalid".into()),
                None,
                None,
                None,
            )
            .unwrap();

        let (stop_local, stopped_local) = watch::channel(false);
        let local_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            local_router.clone(),
            local_state.clone(),
            stopped_local,
            url.clone(),
            local.relay_token.clone().unwrap(),
        ));

        let spawn_peer = |peer_cfg: DaemonConfig, relay_url: String| {
            let (stop_tx, mut stop_rx) = watch::channel(false);
            let task = tokio::spawn(async move {
                let (mut socket, handshake) = connect_async(&relay_url).await.unwrap();
                let registration = chariox_relay::protocol::DaemonRegistration {
                    auth_token: peer_cfg.relay_token.clone().unwrap(),
                    daemon_id: peer_cfg.daemon_id.clone(),
                    machine_id: peer_cfg.host_machine_id.clone(),
                    machine_alias: Some("ns3042610".into()),
                    os_machine_name: None,
                    machine_name_chosen: false,
                    os_name: Some(peer_cfg.os_name.clone()),
                    kernel_started_at_ms: crate::session::unix_epoch_ms(),
                    daemon_alias: None,
                    kernel_alias: Some("ns3042610".into()),
                    public_key: peer_cfg.relay_public_key.clone(),
                    capabilities: vec![
                        "kernel_websocket".into(),
                        "relay_peer_transport".into(),
                        crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_CAPABILITY.into(),
                        crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_PULL_CAPABILITY.into(),
                        crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_ANTIGRAVITY_CAPABILITY
                            .into(),
                    ],
                    available_providers: vec!["antigravity".into()],
                    provider_accounts: vec![chariox_relay::protocol::RelayProviderAccountSummary {
                        copyable: true,
                        provider: "antigravity".into(),
                        state: "authenticated".into(),
                        auth_type: None,
                        account_id: Some("antigravity-1".into()),
                        email: Some("agy@example.invalid".into()),
                        organization_id: None,
                        organization_name: None,
                        subscription_type: None,
                        alias: Some("antigravity-1".into()),
                    }],
                    accepting_remote_leases: false,
                    leased_agent_count: 0,
                    local_session_count: 0,
                    local_protocol: Some(
                        chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL,
                    ),
                };
                socket
                    .send(Message::Text(
                        serde_json::to_string(
                            &crate::transport::relay_socket_connect::daemon_register(
                                &relay_url,
                                &handshake,
                                registration,
                                &peer_cfg.relay_private_key,
                            )
                            .unwrap(),
                        )
                        .unwrap()
                        .into(),
                    ))
                    .await
                    .unwrap();
                let _ = stop_rx.changed().await;
                let _ = socket.close(None).await;
            });
            (stop_tx, task)
        };

        let (stop_a, task_a) = spawn_peer(peer_a.clone(), url.clone());
        let (stop_b, task_b) = spawn_peer(peer_b.clone(), url.clone());

        wait_until_connected(&local_state).await;
        wait_for_copy_peer(registry.clone(), &peer_a.daemon_id).await;
        wait_for_copy_peer(registry.clone(), &peer_b.daemon_id).await;

        let listed = source_request(
            &local_router,
            serde_json::json!({"ListProviderAccountCopyOffers":{}}),
        )
        .await
        .unwrap();
        let offers = listed["ProviderAccountCopyOffers"]["offers"]
            .as_array()
            .expect("offers array");
        let by_kernel: BTreeMap<String, String> = offers
            .iter()
            .map(|o| {
                (
                    o["source_kernel_id"].as_str().unwrap().to_string(),
                    o["source_label"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            by_kernel.get(&peer_a.daemon_id).map(String::as_str),
            Some("ns3042610-2"),
            "row 1003: peer A offer must carry its full Cloud machine name: {offers:?}"
        );
        assert_eq!(
            by_kernel.get(&peer_b.daemon_id).map(String::as_str),
            Some("ns3042610-5"),
            "row 1003: peer B offer must carry its full Cloud machine name: {offers:?}"
        );
        assert_eq!(
            by_kernel.get(&local.daemon_id).map(String::as_str),
            Some("ns3042610-6"),
            "row 1003: local self-offer must carry its full Cloud machine name: {offers:?}"
        );

        let _ = stop_a.send(true);
        let _ = stop_b.send(true);
        let _ = task_a.await;
        let _ = task_b.await;
        let _ = stop_local.send(true);
        let _ = local_task.await;
        let _ = stop_cloud.send(true);
        let _ = cloud_task.await;
        let _ = stop_relay.send(());
        let _ = relay_task.await;
    });
}

#[test]
fn row_1312_copy_offers_skip_and_report_one_failing_peer_among_two_good_ones() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());

        let mut local = config(&root, "kernel-local-1312");
        local.host_machine_id = "machine-local-1312".into();
        local.machine_name_for_tests = Some("mac-20a7".into());
        local.cloud_relay.as_mut().unwrap().machine_id = Some("machine-local-1312".into());

        let mut peer_a = config(&root, "kernel-good-a");
        peer_a.host_machine_id = "machine-good-a".into();

        let mut peer_bad = config(&root, "kernel-bad-lima");
        peer_bad.host_machine_id = "machine-bad-lima".into();

        let mut peer_b = config(&root, "kernel-good-b");
        peer_b.host_machine_id = "machine-good-b".into();

        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        local.cloud_relay.as_mut().unwrap().api_url = cloud_url;

        let peers_json: Vec<_> = [
            (&local, "mac-20a7"),
            (&peer_a, "good-peer-a"),
            (&peer_bad, "lima-phoneusb"),
            (&peer_b, "good-peer-b"),
        ]
        .into_iter()
        .map(|(cfg, full_label)| {
            serde_json::json!({
                "targetId": cfg.daemon_id,
                "label": full_label,
                "peer": {
                    "relayRealmId": "copy-realm",
                    "machineId": cfg.host_machine_id,
                    "kernelId": cfg.daemon_id,
                    "relayPublicKey": cfg.relay_public_key,
                    "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&cfg.relay_public_key),
                }
            })
        })
        .collect();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _ = stopped_cloud.changed() => break,
                    accepted = cloud.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let mut buf = [0u8; 4096];
                        let _ = socket.read(&mut buf).await.unwrap();
                        let body = serde_json::json!({ "peers": peers_json }).to_string();
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        socket.write_all(reply.as_bytes()).await.unwrap();
                    }
                }
            }
        });

        let relay_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", relay_listener.local_addr().unwrap());
        let peer_a_clone = peer_a.clone();
        let peer_b_clone = peer_b.clone();
        let (stop_relay, mut stopped_relay) = watch::channel(false);
        let relay_task = tokio::spawn(async move {
            let make_kernel = |cfg: &DaemonConfig, alias: &str, acct: &str| {
                chariox_relay::protocol::RelayKernelPresence {
                    kernel_id: cfg.daemon_id.clone(),
                    machine_id: cfg.host_machine_id.clone(),
                    machine_alias: Some(alias.into()),
                    relay_alias: Some(alias.into()),
                    kernel_alias: Some(alias.into()),
                    available_providers: vec!["antigravity".into()],
                    provider_accounts: vec![chariox_relay::protocol::RelayProviderAccountSummary {
                        copyable: true,
                        provider: "antigravity".into(),
                        state: "authenticated".into(),
                        auth_type: None,
                        account_id: Some(acct.into()),
                        email: Some(format!("{acct}@example.invalid")),
                        organization_id: None,
                        organization_name: None,
                        subscription_type: None,
                        alias: Some(acct.into()),
                    }],
                    capabilities: vec![
                        "kernel_websocket".into(),
                        "relay_peer_transport".into(),
                        crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_CAPABILITY.into(),
                        crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_PULL_CAPABILITY.into(),
                        crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_ANTIGRAVITY_CAPABILITY
                            .into(),
                    ],
                    accepting_remote_leases: false,
                    leased_agent_count: 0,
                    local_session_count: 0,
                    public_key: cfg.relay_public_key.clone(),
                    local_protocol: Some(
                        chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL,
                    ),
                    kernel_started_at_ms: Some(crate::session::unix_epoch_ms()),
                }
            };
            let kernel_a = make_kernel(&peer_a_clone, "good-peer-a", "agy-a");
            let kernel_b = make_kernel(&peer_b_clone, "good-peer-b", "agy-b");
            let mut conns = Vec::new();
            loop {
                tokio::select! {
                    _ = stopped_relay.changed() => break,
                    accepted = relay_listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let kernel_a = kernel_a.clone();
                        let kernel_b = kernel_b.clone();
                        conns.push(tokio::spawn(async move {
                            let Ok(mut socket) = crate::transport::relay_socket_connect::accept_as_relay(stream).await else { return };
                            while let Some(Ok(msg)) = socket.next().await {
                                let Message::Text(text) = msg else { continue };
                                let Ok(env) = serde_json::from_str::<chariox_relay::protocol::RelayEnvelope>(&text) else { continue };
                                match env {
                                    chariox_relay::protocol::RelayEnvelope::DaemonRegister { .. } => {
                                        let _ = socket.send(Message::Text(
                                            serde_json::to_string(&chariox_relay::protocol::RelayEnvelope::DaemonRegistered).unwrap().into()
                                        )).await;
                                    }
                                    chariox_relay::protocol::RelayEnvelope::ClientMetadataRequest { request_id, query, .. } => {
                                        let response = match query {
                                            chariox_relay::protocol::RelayMetadataQuery::ListLiveMachines => {
                                                chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                    request_id,
                                                    machines: Some(vec![
                                                        chariox_relay::protocol::RelayMachinePresence {
                                                            machine_id: "machine-good-a".into(),
                                                            machine_alias: Some("good-peer-a".into()),
                                                            os_machine_name: None,
                                                            machine_name_chosen: false,
                                                            kernel_count: 1,
                                                            available_providers: vec!["antigravity".into()],
                                                            provider_accounts: vec![],
                                                            update_needed_kernels: vec![],
                                                        },
                                                        chariox_relay::protocol::RelayMachinePresence {
                                                            machine_id: "machine-bad-lima".into(),
                                                            machine_alias: Some("lima-phoneusb".into()),
                                                            os_machine_name: None,
                                                            machine_name_chosen: false,
                                                            kernel_count: 1,
                                                            available_providers: vec![],
                                                            provider_accounts: vec![],
                                                            update_needed_kernels: vec![],
                                                        },
                                                        chariox_relay::protocol::RelayMachinePresence {
                                                            machine_id: "machine-good-b".into(),
                                                            machine_alias: Some("good-peer-b".into()),
                                                            os_machine_name: None,
                                                            machine_name_chosen: false,
                                                            kernel_count: 1,
                                                            available_providers: vec!["antigravity".into()],
                                                            provider_accounts: vec![],
                                                            update_needed_kernels: vec![],
                                                        },
                                                    ]),
                                                    kernels: None,
                                                    kernel: None,
                                                    error: None,
                                                }
                                            }
                                            chariox_relay::protocol::RelayMetadataQuery::ListLiveKernelsForMachine { machine_ref } => {
                                                match machine_ref.as_str() {
                                                    "machine-good-a" => chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                        request_id,
                                                        machines: None,
                                                        kernels: Some(vec![kernel_a.clone()]),
                                                        kernel: None,
                                                        error: None,
                                                    },
                                                    "machine-bad-lima" => chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                        request_id,
                                                        machines: None,
                                                        kernels: None,
                                                        kernel: None,
                                                        error: Some(chariox_relay::protocol::RelayError {
                                                            code: "rate_limited".into(),
                                                            message: "rate limit exceeded".into(),
                                                            retryable: false,
                                                        }),
                                                    },
                                                    "machine-good-b" => chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                        request_id,
                                                        machines: None,
                                                        kernels: Some(vec![kernel_b.clone()]),
                                                        kernel: None,
                                                        error: None,
                                                    },
                                                    _ => chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                        request_id,
                                                        machines: None,
                                                        kernels: Some(vec![]),
                                                        kernel: None,
                                                        error: None,
                                                    },
                                                }
                                            }
                                            _ => continue,
                                        };
                                        let _ = socket.send(Message::Text(
                                            serde_json::to_string(&response).unwrap().into()
                                        )).await;
                                    }
                                    _ => {}
                                }
                            }
                        }));
                    }
                }
            }
            for conn in conns {
                conn.abort();
            }
        });

        local.relay_url = Some(url.clone());
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(local.clone()).unwrap()));
        let local_state = app.lock().await.relay_client_state();
        let local_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 16));

        let (stop_local, stopped_local) = watch::channel(false);
        let local_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            local_router.clone(),
            local_state.clone(),
            stopped_local,
            url.clone(),
            local.relay_token.clone().unwrap(),
        ));

        tokio::time::timeout(Duration::from_secs(5), async {
            while !local_state.read().await.connected() {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("local daemon must register on stand-in relay");

        let listed = source_request(
            &local_router,
            serde_json::json!({"ListProviderAccountCopyOffers":{}}),
        )
        .await
        .expect("one failing peer must not abort offers from healthy peers");

        let offers = listed["ProviderAccountCopyOffers"]["offers"]
            .as_array()
            .expect("offers array");
        let offered_kernels: std::collections::BTreeSet<&str> = offers
            .iter()
            .map(|o| o["source_kernel_id"].as_str().unwrap())
            .collect();
        assert_eq!(
            offered_kernels,
            std::collections::BTreeSet::from([peer_a.daemon_id.as_str(), peer_b.daemon_id.as_str()]),
            "both healthy peers must still be offered: {offers:?}"
        );

        let unavailable = listed["ProviderAccountCopyOffers"]["unavailable_peers"]
            .as_array()
            .expect("unavailable_peers must report the skipped peer");
        assert_eq!(
            unavailable.len(),
            1,
            "expected 1 skipped peer: {unavailable:?}"
        );
        assert_eq!(unavailable[0]["machine_id"], "machine-bad-lima");
        assert_eq!(unavailable[0]["peer_label"], "lima-phoneusb");
        assert_eq!(unavailable[0]["code"], "provider_account_copy_unavailable");
        let msg = unavailable[0]["message"].as_str().unwrap();
        assert!(
            msg.contains("lima-phoneusb") && !msg.to_ascii_lowercase().contains("the target"),
            "must name the failing peer instead of 'the target': {msg}"
        );

        // Pulling directly from the failing peer must report that peer as unavailable (not missing profile).
        let pull_bad = source_request(
            &local_router,
            serde_json::json!({"CopyProviderAccountFromKernel":{
                "provider":"antigravity",
                "account_profile":"agy-bad",
                "operation_id":"pull-bad-1312",
                "source_kernel_id": peer_bad.daemon_id,
                "source_key_thumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&peer_bad.relay_public_key),
                "replace":false
            }}),
        )
        .await;
        match pull_bad {
            Err(DaemonError::ProviderAccountCopy { code, message, .. }) => {
                assert_eq!(code, "provider_account_copy_unavailable");
                assert!(
                    message.contains("lima-phoneusb")
                        && !message.to_ascii_lowercase().contains("the target"),
                    "pull failure must name lima-phoneusb, not 'the target': {message}"
                );
            }
            other => panic!("expected unavailable error naming lima-phoneusb, got {other:?}"),
        }

        let _ = stop_local.send(true);
        let _ = local_task.await;
        let _ = stop_cloud.send(true);
        let _ = cloud_task.await;
        let _ = stop_relay.send(true);
        let _ = relay_task.await;
    });
}

#[test]
fn row_1312_copy_offers_reports_old_protocol_peer_and_names_peer_on_total_failure() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let _home = RelayTestHome::new();
        let root = PathBuf::from(std::env::var_os("CHARIOX_HOME").unwrap());

        let mut local = config(&root, "kernel-local-1312b");
        local.host_machine_id = "machine-local-1312b".into();
        local.cloud_relay.as_mut().unwrap().machine_id = Some("machine-local-1312b".into());

        let mut peer_old = config(&root, "kernel-old-1022");
        peer_old.host_machine_id = "machine-old-1022".into();

        let mut peer_good = config(&root, "kernel-good-only");
        peer_good.host_machine_id = "machine-good-only".into();

        let cloud = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud.local_addr().unwrap());
        local.cloud_relay.as_mut().unwrap().api_url = cloud_url;

        let peers_json: Vec<_> = [
            (&local, "mac-20a7"),
            (&peer_old, "lima-phoneusb"),
            (&peer_good, "good-peer-1"),
        ]
        .into_iter()
        .map(|(cfg, full_label)| {
            serde_json::json!({
                "targetId": cfg.daemon_id,
                "label": full_label,
                "peer": {
                    "relayRealmId": "copy-realm",
                    "machineId": cfg.host_machine_id,
                    "kernelId": cfg.daemon_id,
                    "relayPublicKey": cfg.relay_public_key,
                    "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&cfg.relay_public_key),
                }
            })
        })
        .collect();
        let (stop_cloud, mut stopped_cloud) = watch::channel(false);
        let cloud_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                tokio::select! {
                    _ = stopped_cloud.changed() => break,
                    accepted = cloud.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let mut buf = [0u8; 4096];
                        let _ = socket.read(&mut buf).await.unwrap();
                        let body = serde_json::json!({ "peers": peers_json }).to_string();
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        socket.write_all(reply.as_bytes()).await.unwrap();
                    }
                }
            }
        });

        let fail_all = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let queried_old = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let relay_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", relay_listener.local_addr().unwrap());
        let peer_old_id = peer_old.daemon_id.clone();
        let peer_good_clone = peer_good.clone();
        let fail_all_srv = fail_all.clone();
        let queried_old_srv = queried_old.clone();
        let (stop_relay, mut stopped_relay) = watch::channel(false);
        let relay_task = tokio::spawn(async move {
            let kernel_good = chariox_relay::protocol::RelayKernelPresence {
                kernel_id: peer_good_clone.daemon_id.clone(),
                machine_id: peer_good_clone.host_machine_id.clone(),
                machine_alias: Some("good-peer-1".into()),
                relay_alias: Some("good-peer-1".into()),
                kernel_alias: Some("good-peer-1".into()),
                available_providers: vec!["antigravity".into()],
                provider_accounts: vec![chariox_relay::protocol::RelayProviderAccountSummary {
                    copyable: true,
                    provider: "antigravity".into(),
                    state: "authenticated".into(),
                    auth_type: None,
                    account_id: Some("agy-1".into()),
                    email: Some("agy-1@example.invalid".into()),
                    organization_id: None,
                    organization_name: None,
                    subscription_type: None,
                    alias: Some("agy-1".into()),
                }],
                capabilities: vec![
                    "kernel_websocket".into(),
                    "relay_peer_transport".into(),
                    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_CAPABILITY.into(),
                    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_PULL_CAPABILITY.into(),
                    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_ANTIGRAVITY_CAPABILITY
                        .into(),
                ],
                accepting_remote_leases: false,
                leased_agent_count: 0,
                local_session_count: 0,
                public_key: peer_good_clone.relay_public_key.clone(),
                local_protocol: Some(
                    chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL,
                ),
                kernel_started_at_ms: Some(crate::session::unix_epoch_ms()),
            };
            let mut conns = Vec::new();
            loop {
                tokio::select! {
                    _ = stopped_relay.changed() => break,
                    accepted = relay_listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let peer_old_id = peer_old_id.clone();
                        let kernel_good = kernel_good.clone();
                        let fail_all_srv = fail_all_srv.clone();
                        let queried_old_srv = queried_old_srv.clone();
                        conns.push(tokio::spawn(async move {
                            let Ok(mut socket) = crate::transport::relay_socket_connect::accept_as_relay(stream).await else { return };
                            while let Some(Ok(msg)) = socket.next().await {
                                let Message::Text(text) = msg else { continue };
                                let Ok(env) = serde_json::from_str::<chariox_relay::protocol::RelayEnvelope>(&text) else { continue };
                                match env {
                                    chariox_relay::protocol::RelayEnvelope::DaemonRegister { .. } => {
                                        let _ = socket.send(Message::Text(
                                            serde_json::to_string(&chariox_relay::protocol::RelayEnvelope::DaemonRegistered).unwrap().into()
                                        )).await;
                                    }
                                    chariox_relay::protocol::RelayEnvelope::ClientMetadataRequest { request_id, query, .. } => {
                                        let response = match query {
                                            chariox_relay::protocol::RelayMetadataQuery::ListLiveMachines => {
                                                if fail_all_srv.load(std::sync::atomic::Ordering::SeqCst) {
                                                    chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                        request_id,
                                                        machines: None,
                                                        kernels: None,
                                                        kernel: None,
                                                        error: Some(chariox_relay::protocol::RelayError {
                                                            code: "rate_limited".into(),
                                                            message: "relay busy".into(),
                                                            retryable: false,
                                                        }),
                                                    }
                                                } else {
                                                    chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                        request_id,
                                                        machines: Some(vec![
                                                            chariox_relay::protocol::RelayMachinePresence {
                                                                machine_id: "machine-old-1022".into(),
                                                                machine_alias: Some("lima-phoneusb".into()),
                                                                os_machine_name: None,
                                                                machine_name_chosen: false,
                                                                kernel_count: 0,
                                                                available_providers: vec![],
                                                                provider_accounts: vec![],
                                                                update_needed_kernels: vec![
                                                                    chariox_relay::protocol::RelayUpdateNeededKernel {
                                                                        kernel_id: peer_old_id.clone(),
                                                                        local_protocol: Some(1022),
                                                                    }
                                                                ],
                                                            },
                                                            chariox_relay::protocol::RelayMachinePresence {
                                                                machine_id: "machine-good-only".into(),
                                                                machine_alias: Some("good-peer-1".into()),
                                                                os_machine_name: None,
                                                                machine_name_chosen: false,
                                                                kernel_count: 1,
                                                                available_providers: vec!["antigravity".into()],
                                                                provider_accounts: vec![],
                                                                update_needed_kernels: vec![],
                                                            },
                                                        ]),
                                                        kernels: None,
                                                        kernel: None,
                                                        error: None,
                                                    }
                                                }
                                            }
                                            chariox_relay::protocol::RelayMetadataQuery::ListLiveKernelsForMachine { machine_ref } => {
                                                if machine_ref == "machine-old-1022" {
                                                    queried_old_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                                                    chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                        request_id,
                                                        machines: None,
                                                        kernels: None,
                                                        kernel: None,
                                                        error: Some(chariox_relay::protocol::RelayError {
                                                            code: "unsupported".into(),
                                                            message: "old protocol 1022".into(),
                                                            retryable: false,
                                                        }),
                                                    }
                                                } else {
                                                    chariox_relay::protocol::RelayEnvelope::ClientMetadataResponse {
                                                        request_id,
                                                        machines: None,
                                                        kernels: Some(vec![kernel_good.clone()]),
                                                        kernel: None,
                                                        error: None,
                                                    }
                                                }
                                            }
                                            _ => continue,
                                        };
                                        let _ = socket.send(Message::Text(
                                            serde_json::to_string(&response).unwrap().into()
                                        )).await;
                                    }
                                    _ => {}
                                }
                            }
                        }));
                    }
                }
            }
            for conn in conns {
                conn.abort();
            }
        });

        local.relay_url = Some(url.clone());
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(local.clone()).unwrap()));
        let local_state = app.lock().await.relay_client_state();
        let local_router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 16));

        let (stop_local, stopped_local) = watch::channel(false);
        let local_task = tokio::spawn(run_daemon_relay_connector_with_router_and_static_relay(
            local_router.clone(),
            local_state.clone(),
            stopped_local,
            url.clone(),
            local.relay_token.clone().unwrap(),
        ));

        tokio::time::timeout(Duration::from_secs(5), async {
            while !local_state.read().await.connected() {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("local daemon must register on stand-in relay");

        // Part 1: old protocol peer (1022) is skipped & reported, healthy peer stays listed.
        let listed = source_request(
            &local_router,
            serde_json::json!({"ListProviderAccountCopyOffers":{}}),
        )
        .await
        .expect("old-protocol peer must not block healthy peer offers");
        assert!(
            !queried_old.load(std::sync::atomic::Ordering::SeqCst),
            "kernel_count == 0 old-protocol machine must not be queried with ListLiveKernelsForMachine"
        );
        let offers = listed["ProviderAccountCopyOffers"]["offers"]
            .as_array()
            .unwrap();
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0]["source_kernel_id"], peer_good.daemon_id);
        let unavailable = listed["ProviderAccountCopyOffers"]["unavailable_peers"]
            .as_array()
            .expect("old-protocol peer must be reported in unavailable_peers");
        assert_eq!(unavailable.len(), 1);
        assert_eq!(unavailable[0]["peer_label"], "lima-phoneusb");
        assert_eq!(unavailable[0]["code"], "provider_account_copy_unsupported");
        let old_msg = unavailable[0]["message"].as_str().unwrap();
        assert!(
            old_msg.contains("lima-phoneusb")
                && old_msg.contains("1022")
                && !old_msg.to_ascii_lowercase().contains("the target"),
            "unexpected old-protocol peer message: {old_msg}"
        );

        // Part 2: total discovery failure with 0 local offers names the failing peers, not "the target".
        fail_all.store(true, std::sync::atomic::Ordering::SeqCst);
        let failed = source_request(
            &local_router,
            serde_json::json!({"ListProviderAccountCopyOffers":{}}),
        )
        .await;
        match failed {
            Err(DaemonError::ProviderAccountCopy { code, message, .. }) => {
                assert_eq!(code, "provider_account_copy_unavailable");
                assert!(
                    message.contains("lima-phoneusb")
                        && message.contains("good-peer-1")
                        && !message.to_ascii_lowercase().contains("the target"),
                    "total discovery failure must name the unchecked peers, not 'the target': {message}"
                );
            }
            other => panic!("expected peer-named unavailable error, got {other:?}"),
        }

        let _ = stop_local.send(true);
        let _ = local_task.await;
        let _ = stop_cloud.send(true);
        let _ = cloud_task.await;
        let _ = stop_relay.send(true);
        let _ = relay_task.await;
    });
}
