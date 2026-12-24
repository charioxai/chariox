//! MP-08 / MP-09 / MP-10 / MP-11: a Vault-backed provider login travels in the
//! managed-context package, sealed, and lands in the new machine's own Vault.
use super::*;
use crate::error::DaemonError;
use std::path::Path;
use std::path::PathBuf;
use crate::account_profile::ProviderAccountProfileRegistry;
use std::fs;
use crate::account_profile::{ProviderAccountAuthState, VaultLoginOpen, VaultLoginSeal};
use crate::config::{CredentialVaultBackend, DaemonConfig};
use crate::provider_vault_login::VaultLoginMaterialization;
use crate::runtime::terminal_pairings::public_key_thumbprint;

const OWNER: &str = "owner-a";
const PASSPHRASE: &str = "vault-carry-test-passphrase";
const FIRST_TOKEN: &str = "sk-ant-oat01-FAKEVAULTCARRYFIRST-0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnop";
const SECOND_TOKEN: &str = "sk-ant-oat01-FAKEVAULTCARRYSECOND-0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmn";

/// One kernel: its own home (so its own credential registry), Vault, relay key and accounts.
struct Kernel {
    home: PathBuf,
    config: DaemonConfig,
    registry: ProviderAccountProfileRegistry,
}

impl Kernel {
    fn new(root: &Path, id: &str) -> Self {
        let home = root.join(id);
        fs::create_dir_all(&home).expect("create kernel home");
        let mut config = DaemonConfig::new(id, id, "owner");
        config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path =
            home.join("vault.json").to_string_lossy().into_owned();
        let registry = ProviderAccountProfileRegistry::open(home.join("accounts.json"))
            .expect("open account registry");
        let kernel = Self {
            home,
            config,
            registry,
        };
        kernel.enter();
        crate::secret::unlock_chariox_encrypted_vault(
            Path::new(&kernel.config.user_config.credential_vault.path),
            PASSPHRASE,
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("open the kernel's Vault");
        kernel
    }

    /// A new machine whose configured Vault nobody has created or opened yet.
    fn with_unopened_vault(root: &Path, id: &str) -> Self {
        let home = root.join(id);
        fs::create_dir_all(&home).expect("create kernel home");
        let mut config = DaemonConfig::new(id, id, "owner");
        config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path =
            home.join("vault.json").to_string_lossy().into_owned();
        let registry = ProviderAccountProfileRegistry::open(home.join("accounts.json"))
            .expect("open account registry");
        let kernel = Self {
            home,
            config,
            registry,
        };
        kernel.enter();
        kernel
    }

    /// The credential registry is per kernel home; a test plays both kernels in one process.
    fn enter(&self) {
        std::env::set_var("CHARIOX_HOME", &self.home);
    }

    fn thumbprint(&self) -> String {
        public_key_thumbprint(&self.config.relay_public_key)
    }

    fn vault_login_profile(&self, label: &str, token: &str) -> String {
        self.enter();
        let profile = self
            .registry
            .create_managed(OWNER, "claude", label)
            .expect("create profile");
        crate::test_support::authenticate_provider_account(
            &self.registry,
            OWNER,
            "claude",
            &profile.profile_id,
        )
        .expect("authenticate profile");
        crate::provider::store_provider_account_credential(
            &self.config,
            OWNER,
            "claude",
            &profile.profile_id,
            token,
            false,
        )
        .expect("store Vault credential");
        profile.profile_id
    }

    fn vault_token(&self, profile_id: &str) -> Option<String> {
        self.enter();
        crate::provider::resolve_provider_account_credentials(
            &self.config,
            OWNER,
            "claude",
            profile_id,
        )
        .ok()?
        .iter()
        .next()
        .map(|(_, value)| value.to_string())
    }
}

struct Transfer {
    fixture: PackageFixture,
    source: Kernel,
    target: Kernel,
    _claude: crate::test_support::TestClaudeExecutable,
    _env: crate::env_lock::EnvGuard,
}

impl Transfer {
    fn new(label: &str) -> Self {
        let env = crate::env_lock::lock();
        let claude = crate::test_support::TestClaudeExecutable::new();
        let mut fixture = PackageFixture::new(label);
        let source = Kernel::new(&fixture.root, "source-kernel-1");
        let target = Kernel::new(&fixture.root, "target-kernel-1");
        fixture.binding.source_key_thumbprint = source.thumbprint();
        fixture.binding.target_key_thumbprint = target.thumbprint();
        Self {
            fixture,
            source,
            target,
            _claude: claude,
            _env: env,
        }
    }

    fn with_unopened_target(label: &str) -> Self {
        let env = crate::env_lock::lock();
        let claude = crate::test_support::TestClaudeExecutable::new();
        let mut fixture = PackageFixture::new(label);
        let source = Kernel::new(&fixture.root, "source-kernel-1");
        let target = Kernel::with_unopened_vault(&fixture.root, "target-kernel-1");
        fixture.binding.source_key_thumbprint = source.thumbprint();
        fixture.binding.target_key_thumbprint = target.thumbprint();
        Self {
            fixture,
            source,
            target,
            _claude: claude,
            _env: env,
        }
    }

    fn seal<'a>(&'a self, context_id: &'a str) -> VaultLoginSeal<'a> {
        VaultLoginSeal {
            source_private_key: &self.source.config.relay_private_key,
            target_public_key: &self.target.config.relay_public_key,
            context_id,
            source_kernel_id: &self.fixture.binding.source_kernel_id,
            target_kernel_id: &self.fixture.binding.target_kernel_id,
        }
    }

    /// The package the source kernel composes for `profile_ids`, as the outbound service does.
    fn export(&self, context_id: &str, profile_ids: &[&str]) -> ManagedContextPackageExportResult {
        self.export_with_kernel(context_id, profile_ids, ManagedContextPackageKernel::Empty)
    }

    /// The source kernel's own Vault, sealed for the target as a managed kernel context carries it.
    fn kernel_context_with_vault(&self, context_id: &str) -> ManagedContextPackageKernel {
        self.source.enter();
        let vault = crate::secret::export_transferred_vault_snapshot(
            &self.source.config.user_config.credential_vault.path,
            context_id,
            &self.fixture.binding.source_kernel_id,
            &self.source.config.relay_private_key,
            &self.fixture.binding.target_kernel_id,
            &self.target.config.relay_public_key,
        )
        .expect("export the source Vault");
        let payload = KernelContextPayload {
            schema_version: crate::managed_context::kernel::KERNEL_CONTEXT_SCHEMA_VERSION,
            context_id: context_id.to_string(),
            source_kernel_id: self.fixture.binding.source_kernel_id.clone(),
            source_key_thumbprint: self.source.thumbprint(),
            target_kernel_id: self.fixture.binding.target_kernel_id.clone(),
            target_key_thumbprint: self.target.thumbprint(),
            compatibility: KernelContextCompatibility {
                source_kernel_version: "0.1.0".to_string(),
                local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                relay_peer_protocol_version:
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            },
            extensions: Vec::new(),
            dependencies: Vec::new(),
            vault: Some(vault),
        };
        let snapshot_sha256 = sha256_bytes(&serde_json::to_vec(&payload).unwrap());
        ManagedContextPackageKernel::FromKernel(Box::new(KernelContextSnapshot {
            payload,
            snapshot_sha256,
        }))
    }

    fn export_with_kernel(
        &self,
        context_id: &str,
        profile_ids: &[&str],
        kernel_context: ManagedContextPackageKernel,
    ) -> ManagedContextPackageExportResult {
        self.export_with_kernel_and_seed(context_id, profile_ids, kernel_context, None)
    }

    /// The key of the source Vault, sealed for the target kernel as the outbound service does for a
    /// machine with no Vault of its own.
    fn vault_seed_for(&self, target: &Kernel) -> crate::secret::VaultKeySeed {
        self.source.enter();
        crate::secret::export_vault_key_seed(
            &self.source.config.user_config.credential_vault.path,
            &self.fixture.binding.source_kernel_id,
            &self.source.config.relay_private_key,
            &self.fixture.binding.target_kernel_id,
            &target.config.relay_public_key,
        )
        .expect("seal the Vault key")
    }

    fn export_with_kernel_and_seed(
        &self,
        context_id: &str,
        profile_ids: &[&str],
        kernel_context: ManagedContextPackageKernel,
        vault_seed: Option<Box<crate::secret::VaultKeySeed>>,
    ) -> ManagedContextPackageExportResult {
        self.source.enter();
        let mut ids = profile_ids.to_vec();
        ids.sort_unstable();
        let vault_logins = ids
            .iter()
            .map(|id| {
                self.source
                    .registry
                    .export_vault_login(
                        &self.source.config,
                        OWNER,
                        "claude",
                        id,
                        &self.seal(context_id),
                    )
                    .expect("export Vault login")
            })
            .collect();
        let mut request = self.fixture.export_request(kernel_context);
        request.plan.context_id = context_id.to_string();
        request.plan.development = ManagedContextDevelopmentSelection::Empty;
        request.development = ManagedContextPackageDevelopment::Empty;
        request.plan.provider_accounts = ManagedContextProviderAccountSelection::Selected {
            accounts: ids
                .iter()
                .map(|id| ManagedContextProviderAccount {
                    provider: "claude".to_string(),
                    account_profile: (*id).to_string(),
                })
                .collect(),
        };
        request.provider_accounts = ManagedContextPackageProviderAccounts::Selected {
            materializations: Vec::new(),
            vault_logins,
            vault_seed,
        };
        request.package_path = self.fixture.root.join(format!("{context_id}.chariox"));
        export_managed_context_package(request).expect("export package")
    }

    fn apply(
        &self,
        exported: &ManagedContextPackageExportResult,
    ) -> Result<ManagedContextPackageImportReceipt, DaemonError> {
        self.target.enter();
        apply_managed_context_package(ManagedContextPackageApplicationRequest {
            transfer_id: format!("ctx_{}", exported.plan.context_id),
            package_path: exported.package_path.clone(),
            expected_package_sha256: exported.package_sha256.clone(),
            expected_binding: ManagedContextPackageBinding {
                plan: exported.plan.clone(),
                ..self.fixture.binding.clone()
            },
            development_destination_root: self.fixture.root.join("unused-development"),
            target_private_key: self.target.config.relay_private_key.clone(),
            context_import_target: None,
            provider_account_target: Some(self.target_accounts()),
            git_credential_target: None,
            event_connection_target: None,
        })
    }

    fn target_accounts(&self) -> ManagedContextProviderAccountImportTarget {
        ManagedContextProviderAccountImportTarget {
            registry: self.target.registry.clone(),
            owner_user_id: OWNER.to_string(),
            config: self.target.config.clone(),
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        std::env::remove_var("CHARIOX_HOME");
        let _ = fs::remove_dir_all(&self.fixture.root);
    }
}

/// Every file under `root` as text, to prove a value is nowhere on disk but in a Vault.
fn plain_files_containing(root: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            stack.extend(
                fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        } else if metadata.is_file() {
            let bytes = fs::read(&path).unwrap_or_default();
            if bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn a_vault_login_is_exported_sealed_and_carries_no_plain_value() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-export");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-export", &[&profile_id]);

    assert!(exported.provider_accounts_sha256.is_some());
    let package = fs::read(&exported.package_path).expect("read package");
    assert!(
        !package
            .windows(FIRST_TOKEN.len())
            .any(|w| w == FIRST_TOKEN.as_bytes()),
        "the package digest covers ciphertext only"
    );
    let login = transfer
        .source
        .registry
        .export_vault_login(
            &transfer.source.config,
            OWNER,
            "claude",
            &profile_id,
            &transfer.seal("context-export"),
        )
        .expect("export Vault login");
    assert!(!format!("{login:?}").contains(FIRST_TOKEN));
    assert!(!serde_json::to_string(&login).unwrap().contains(FIRST_TOKEN));
    assert!(!format!("{:?}", exported).contains(FIRST_TOKEN));
}

#[test]
fn the_new_machine_writes_the_login_into_its_own_vault_and_registers_the_profile() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-import");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-import", &[&profile_id]);

    let receipt = transfer.apply(&exported).expect("apply package");

    let ManagedContextImportedProviderAccounts::Selected { accounts, .. } =
        &receipt.provider_accounts
    else {
        panic!("selected provider account became None")
    };
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].profile_id, profile_id);
    transfer.target.enter();
    let imported = transfer
        .target
        .registry
        .get(OWNER, "claude", &profile_id)
        .expect("the profile is registered on the new machine");
    assert_eq!(imported.auth_state, ProviderAccountAuthState::Authenticated);
    assert!(
        imported.last_validated_at_ms.is_some(),
        "the official check left its marker"
    );
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN),
        "the token is in the machine's own Vault under the same handle"
    );
    assert_ne!(
        transfer.target.config.user_config.credential_vault.path,
        transfer.source.config.user_config.credential_vault.path
    );
    // A retry of the same package installs nothing twice.
    transfer
        .apply(&exported)
        .expect("repeat apply is idempotent");
}

#[test]
fn a_carried_default_setup_token_login_becomes_the_new_machines_default_account() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-default");
    let source_default = transfer
        .source
        .registry
        .migrate_effective_defaults(OWNER, &transfer.source.home.join("native"))
        .expect("the home kernel has its default Claude account")
        .into_iter()
        .find(|profile| profile.provider == "claude")
        .expect("default Claude profile")
        .profile_id;
    crate::test_support::authenticate_provider_account(
        &transfer.source.registry,
        OWNER,
        "claude",
        &source_default,
    )
    .expect("authenticate the default account");
    transfer.source.enter();
    crate::provider::store_provider_account_credential(
        &transfer.source.config,
        OWNER,
        "claude",
        &source_default,
        FIRST_TOKEN,
        false,
    )
    .expect("the setup token is stored in the home Vault");
    transfer.target.enter();
    let machine_default = transfer
        .target
        .registry
        .migrate_effective_defaults(OWNER, &transfer.target.home.join("native"))
        .expect("the new machine has its own signed-out default")
        .into_iter()
        .find(|profile| profile.provider == "claude")
        .expect("machine default Claude profile")
        .profile_id;
    let exported = transfer.export("context-default", &[&source_default]);

    let receipt = transfer.apply(&exported).expect("apply package");

    transfer.target.enter();
    let selected = transfer
        .target
        .registry
        .get(OWNER, "claude", "default")
        .expect("the new machine has a default Claude account");
    assert_eq!(
        selected.profile_id, source_default,
        "Claude on the new machine uses the carried login, not its own signed-out default"
    );
    assert_eq!(selected.auth_state, ProviderAccountAuthState::Authenticated);
    assert!(
        !transfer
            .target
            .registry
            .get(OWNER, "claude", &machine_default)
            .expect("the machine's own profile stays")
            .is_default
    );
    let ManagedContextImportedProviderAccounts::Selected { accounts, .. } =
        &receipt.provider_accounts
    else {
        panic!("selected provider account became None")
    };
    transfer
        .target
        .registry
        .rollback_managed_context_account(&transfer.target.config, OWNER, &accounts[0])
        .expect("roll back the carried login");
    assert_eq!(
        transfer
            .target
            .registry
            .get(OWNER, "claude", "default")
            .expect("a default remains after the rollback")
            .profile_id,
        machine_default,
        "a rollback gives the machine its own default back"
    );
}

#[test]
fn no_secret_value_reaches_the_receipt_the_package_or_any_plain_file() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-scan");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-scan", &[&profile_id]);
    let receipt = transfer.apply(&exported).expect("apply package");

    let receipt_text = format!("{receipt:?}{}", serde_json::to_string(&receipt).unwrap());
    assert!(!receipt_text.contains(FIRST_TOKEN));
    assert!(!format!("{:?}", transfer.target_accounts()).contains(FIRST_TOKEN));
    let leaks = plain_files_containing(&transfer.fixture.root, FIRST_TOKEN);
    let vault_files = [
        &transfer.source.config.user_config.credential_vault.path,
        &transfer.target.config.user_config.credential_vault.path,
    ];
    assert!(
        leaks
            .iter()
            .all(|path| vault_files.iter().any(|vault| Path::new(vault) == path)),
        "the token is plain only inside a Vault file: {leaks:?}"
    );
    assert!(
        leaks.is_empty(),
        "even the Vault files hold it encrypted: {leaks:?}"
    );
}

#[test]
fn a_conflicting_target_profile_is_refused_and_the_earlier_login_rolls_back() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-conflict");
    let first = transfer.source.vault_login_profile("First", FIRST_TOKEN);
    let second = transfer.source.vault_login_profile("Second", SECOND_TOKEN);
    // The second login already reached the new machine through another context.
    transfer
        .apply(&transfer.export("context-earlier", &[&second]))
        .expect("earlier context installs the second login");

    let both = transfer.export("context-both", &[&first, &second]);
    let error = transfer
        .apply(&both)
        .expect_err("the second login conflicts");

    assert!(
        error.to_string().contains("refusing to replace"),
        "typed refusal: {error}"
    );
    transfer.target.enter();
    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "claude", &first)
            .is_err(),
        "the login installed before the conflict is rolled back"
    );
    assert_eq!(
        transfer.target.vault_token(&first),
        None,
        "and so is its Vault value"
    );
    assert_eq!(
        transfer.target.vault_token(&second).as_deref(),
        Some(SECOND_TOKEN),
        "the earlier context's login is untouched"
    );
}

#[test]
fn a_seal_for_another_machine_or_context_is_refused() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-binding");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-binding", &[&profile_id]);
    let mut other_target = transfer.fixture.binding.clone();
    other_target.target_kernel_id = "another-kernel".to_string();
    transfer.target.enter();
    let error = apply_managed_context_package(ManagedContextPackageApplicationRequest {
        transfer_id: "ctx_binding".to_string(),
        package_path: exported.package_path.clone(),
        expected_package_sha256: exported.package_sha256.clone(),
        expected_binding: ManagedContextPackageBinding {
            plan: exported.plan.clone(),
            ..other_target
        },
        development_destination_root: transfer.fixture.root.join("unused-development"),
        target_private_key: transfer.target.config.relay_private_key.clone(),
        context_import_target: None,
        provider_account_target: Some(transfer.target_accounts()),
        git_credential_target: None,
        event_connection_target: None,
    })
    .expect_err("a seal made for kernel-1 is not opened for another-kernel");
    assert!(!error.to_string().contains(FIRST_TOKEN));
    assert!(transfer
        .target
        .registry
        .get(OWNER, "claude", &profile_id)
        .is_err());
    assert_eq!(transfer.target.vault_token(&profile_id), None);
}

/// The official check of this test machine waits until two checks run at once, so two imports
/// of the same profile are both past their first look at the registry before either writes.
fn make_provider_checks_overlap() {
    let executable = PathBuf::from(std::env::var_os("CHARIOX_CLAUDE_BIN").expect("test claude"));
    fs::write(
        &executable,
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.2.0; exit 0; fi
if [ "$1" = -p ]; then
  dir=$(dirname "$0")
  touch "$dir/check.$$"
  waited=0
  while [ "$(ls "$dir"/check.* 2>/dev/null | wc -l)" -lt 2 ] && [ "$waited" -lt 50 ]; do
    sleep 0.1
    waited=$((waited + 1))
  done
  printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{"output_tokens":7},"result":"OK"}'
  exit 0
fi
while IFS= read -r line; do :; done
"#,
    )
    .expect("rewrite the test claude executable");
}

#[test]
fn two_imports_of_one_login_never_delete_the_winning_credential() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-race");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let export = |context_id: &str| {
        transfer.source.enter();
        transfer
            .source
            .registry
            .export_vault_login(
                &transfer.source.config,
                OWNER,
                "claude",
                &profile_id,
                &transfer.seal(context_id),
            )
            .expect("export Vault login")
    };
    let first = export("context-race-a");
    crate::provider::store_provider_account_credential(
        &transfer.source.config,
        OWNER,
        "claude",
        &profile_id,
        SECOND_TOKEN,
        true,
    )
    .expect("rotate the source login");
    let second = export("context-race-b");
    make_provider_checks_overlap();
    transfer.target.enter();
    let binding = &transfer.fixture.binding;
    let install = |context_id: &str, login: &VaultLoginMaterialization| {
        transfer.target.registry.install_vault_login_replica(
            &transfer.target.config,
            OWNER,
            context_id,
            &format!("package-{context_id}"),
            &VaultLoginOpen {
                target_private_key: &transfer.target.config.relay_private_key,
                source_key_thumbprint: &binding.source_key_thumbprint,
                source_kernel_id: &binding.source_kernel_id,
                target_kernel_id: &binding.target_kernel_id,
            },
            login,
        )
    };

    let (result_a, result_b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| install("context-race-a", &first));
        let b = scope.spawn(|| install("context-race-b", &second));
        (a.join().expect("import a"), b.join().expect("import b"))
    });

    let outcomes = [
        ("context-race-a", FIRST_TOKEN, result_a),
        ("context-race-b", SECOND_TOKEN, result_b),
    ];
    let winners: Vec<_> = outcomes
        .iter()
        .filter(|(_, _, result)| result.is_ok())
        .collect();
    assert_eq!(
        winners.len(),
        1,
        "one import wins the profile: {outcomes:?}"
    );
    for (context_id, _, result) in &outcomes {
        if let Err(error) = result {
            let message = error.to_string();
            assert!(
                message.contains("in progress") || message.contains("refusing to replace"),
                "{context_id} gets a typed refusal: {message}"
            );
        }
    }
    let (context_id, token, _) = winners[0];
    transfer.target.enter();
    let stored = transfer
        .target
        .registry
        .get(OWNER, "claude", &profile_id)
        .expect("the winning import published the profile");
    assert_eq!(stored.auth_state, ProviderAccountAuthState::Authenticated);
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(*token),
        "the winning login ({context_id}) still resolves from the Vault"
    );
}

/// Row 1233: a failed provider check during a managed-context import must leave neither
/// the target profile folder nor any session files written by the check behind on disk,
/// and a later rollback of a published Vault login must remove the profile folder too.
#[test]
fn a_failed_provider_check_leaves_no_profile_folder_or_session_files_on_the_target() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("row-1233-failed-check-cleanup");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-row-1233", &[&profile_id]);

    let executable = PathBuf::from(std::env::var_os("CHARIOX_CLAUDE_BIN").expect("test claude"));
    let recorded_dir = transfer.fixture.root.join("recorded-check-dir.txt");
    let write_check_script = |succeed: bool| {
        let (result, exit_code) = if succeed {
            (
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{"output_tokens":7},"result":"CHARIOX_AUTH_OK"}"#,
                0,
            )
        } else {
            (
                r#"{"type":"result","subtype":"success","is_error":true,"num_turns":1,"api_error_status":529,"usage":{"output_tokens":0},"result":"API Error: 529 Overloaded"}"#,
                1,
            )
        };
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = --version ]; then echo 2.2.0; exit 0; fi\n\
             if [ \"$1\" = -p ]; then\n\
               mkdir -p \"$CLAUDE_CONFIG_DIR/projects\"\n\
               printf 'session-data\\n' > \"$CLAUDE_CONFIG_DIR/projects/check.jsonl\"\n\
               printf '%s' \"$CLAUDE_CONFIG_DIR\" > \"{}\"\n\
               printf '%s\\n' '{}'\n\
               exit {}\n\
             fi\n\
             while IFS= read -r line; do :; done\n",
            recorded_dir.display(),
            result,
            exit_code,
        );
        fs::write(&executable, script).expect("rewrite the test claude executable");
    };

    let target_profile_root = transfer
        .target
        .home
        .join("provider-accounts")
        .join(OWNER)
        .join("claude")
        .join(&profile_id);

    // 1. Failed check must leave no profile folder and no check session files on disk.
    write_check_script(false);
    let failed = transfer
        .apply(&exported)
        .expect_err("a failing provider check stops the import");
    assert!(
        matches!(
            failed,
            DaemonError::ManagedContext {
                code: "provider_account_login_check_unavailable",
                operation: "verify provider account login",
                retryable: true,
                ..
            }
        ),
        "expected verify provider account login failure: {failed:?}"
    );
    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "claude", &profile_id)
            .is_err(),
        "failed check leaves no registered profile"
    );
    assert!(
        transfer.target.vault_token(&profile_id).is_none(),
        "failed check writes no Vault credential"
    );
    assert!(
        !target_profile_root.exists(),
        "failed check must not leave the target profile folder behind: {}",
        target_profile_root.display()
    );
    let check_dir = PathBuf::from(
        fs::read_to_string(&recorded_dir).expect("provider check recorded its CLAUDE_CONFIG_DIR"),
    );
    assert!(
        !check_dir.exists(),
        "failed check must clean up its own scratch CLAUDE_CONFIG_DIR: {}",
        check_dir.display()
    );

    // 2. Once the check succeeds, the import publishes cleanly without stale check session files.
    write_check_script(true);
    let receipt = transfer
        .apply(&exported)
        .expect("import succeeds once the provider check passes");
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN)
    );
    assert!(
        target_profile_root.join("claude").exists(),
        "published Vault login creates its managed profile root"
    );
    assert!(
        !target_profile_root
            .join("claude")
            .join("projects")
            .join("check.jsonl")
            .exists(),
        "verification session files must not stay in the published profile folder"
    );
    let passing_check_dir = PathBuf::from(
        fs::read_to_string(&recorded_dir).expect("passing check recorded its CLAUDE_CONFIG_DIR"),
    );
    assert!(
        !passing_check_dir.exists(),
        "passing check cleans up its scratch CLAUDE_CONFIG_DIR: {}",
        passing_check_dir.display()
    );

    // 3. Rolling back the published package removes the profile folder completely.
    transfer.target.enter();
    rollback_managed_context_package_application(
        &receipt,
        &transfer.target.config.relay_private_key,
        Some(&transfer.target_accounts()),
        None,
        None,
    )
    .expect("rollback of published Vault login succeeds");
    assert!(
        !target_profile_root.exists(),
        "rollback must remove the managed profile folder itself: {}",
        target_profile_root.display()
    );
}

/// The refusal every client reads: the whole import is refused, before anything is written.
fn assert_target_vault_locked(error: &DaemonError) {
    match error {
        DaemonError::ManagedContext {
            code, retryable, ..
        } => {
            assert_eq!(*code, "target_vault_locked", "{error:?}");
            assert!(*retryable, "the owner retries after unlocking: {error:?}");
        }
        other => panic!("expected the target_vault_locked refusal: {other:?}"),
    }
}

#[test]
fn a_new_machine_without_an_open_vault_refuses_the_whole_import_and_writes_nothing() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("vault-login-unopened");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-unopened", &[&profile_id]);
    let target_vault = PathBuf::from(&transfer.target.config.user_config.credential_vault.path);
    assert!(!target_vault.exists(), "the new machine has no Vault yet");

    let error = transfer
        .apply(&exported)
        .expect_err("a package that carries a Vault login is refused while the Vault is closed");

    assert_target_vault_locked(&error);
    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "claude", &profile_id)
            .is_err(),
        "no profile points at a value that was never stored"
    );
    assert!(
        !target_vault.exists(),
        "the refusal neither creates nor half-installs a Vault"
    );
    assert!(!format!("{error:?}").contains(FIRST_TOKEN));
    assert!(plain_files_containing(&transfer.fixture.root, FIRST_TOKEN).is_empty());
}

#[test]
fn the_retry_after_unlocking_the_receiving_vault_completes_the_same_package() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("vault-login-locked-retry");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-locked-retry", &[&profile_id]);

    let error = transfer
        .apply(&exported)
        .expect_err("the closed Vault refuses the whole import");
    assert_target_vault_locked(&error);
    assert!(transfer
        .target
        .registry
        .get(OWNER, "claude", &profile_id)
        .is_err());

    transfer.target.enter();
    crate::secret::unlock_chariox_encrypted_vault(
        Path::new(&transfer.target.config.user_config.credential_vault.path),
        PASSPHRASE,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("the owner unlocks the receiving Vault");
    let receipt = transfer
        .apply(&exported)
        .expect("the same package imports once the Vault is open");
    let ManagedContextImportedProviderAccounts::Selected { accounts, .. } =
        &receipt.provider_accounts
    else {
        panic!("the selection stays recorded");
    };
    assert_eq!(accounts.len(), 1, "the login is carried on the retry");
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN)
    );
}

#[test]
fn a_package_without_vault_information_imports_while_the_vault_is_closed() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("vault-login-none");
    let mut request = transfer
        .fixture
        .export_request(ManagedContextPackageKernel::Empty);
    request.plan.context_id = "context-none".to_string();
    request.plan.development = ManagedContextDevelopmentSelection::Empty;
    request.development = ManagedContextPackageDevelopment::Empty;
    request.package_path = transfer.fixture.root.join("context-none.chariox");
    let exported = export_managed_context_package(request).expect("export package");

    transfer
        .apply(&exported)
        .expect("nothing needs the receiving Vault");
}

#[test]
fn a_login_that_reaches_the_vault_is_never_listed_as_left_out() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-not-omitted");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-not-omitted", &[&profile_id]);

    let receipt = transfer.apply(&exported).expect("apply the package");

    let serialized = serde_json::to_value(&receipt).expect("serialize the receipt");
    assert_eq!(
        serialized.pointer("/providerAccounts/accounts/0/profileId"),
        Some(&serde_json::json!(profile_id))
    );
    assert!(
        serialized.pointer("/providerAccounts/omitted").is_none(),
        "a full import keeps its shape: {serialized}"
    );
}

/// A Path 1 target whose configured Vault is where the package's transferred Vault lands.
fn managed_target_without_vault(label: &str) -> Transfer {
    let transfer = Transfer::with_unopened_target(label);
    let home = transfer.fixture.root.join("target-home");
    fs::create_dir_all(home.join(".chariox")).expect("create target home");
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", "path1");
    std::env::remove_var("CHARIOX_CAPABILITY_ISOLATION_ROOT");
    std::env::set_var(
        "CHARIOX_MANAGED_VAULT_PATH",
        &transfer.target.config.user_config.credential_vault.path,
    );
    transfer
}

#[test]
fn a_transferred_vault_is_installed_before_the_login_is_written_into_it() {
    crate::test_support::isolated_env_test!();
    let transfer = managed_target_without_vault("vault-login-transferred");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export_with_kernel(
        "context-transferred",
        &[&profile_id],
        transfer.kernel_context_with_vault("context-transferred"),
    );

    let receipt = transfer
        .apply(&exported)
        .expect("the import completes on a machine whose Vault arrives in the package");

    let ManagedContextImportedProviderAccounts::Selected { accounts, .. } =
        &receipt.provider_accounts
    else {
        panic!("the selection stays recorded");
    };
    assert_eq!(accounts.len(), 1, "the login is carried");
    let imported = transfer
        .target
        .registry
        .get(OWNER, "claude", &profile_id)
        .expect("the profile is registered on the new machine");
    assert_eq!(imported.auth_state, ProviderAccountAuthState::Authenticated);
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN),
        "the token reads back from the installed Vault"
    );
    assert!(!format!("{receipt:?}").contains(FIRST_TOKEN));
}

#[test]
fn a_failure_after_the_login_import_leaves_neither_the_login_nor_the_transferred_vault() {
    crate::test_support::isolated_env_test!();
    let transfer = managed_target_without_vault("vault-login-transferred-rollback");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let context_id = "context-transferred-rollback";
    let kernel_context = transfer.kernel_context_with_vault(context_id);
    transfer.source.enter();
    let vault_logins = vec![transfer
        .source
        .registry
        .export_vault_login(
            &transfer.source.config,
            OWNER,
            "claude",
            &profile_id,
            &transfer.seal(context_id),
        )
        .expect("export Vault login")];
    // The development archive is not an archive, so the last component fails.
    let mut request = transfer.fixture.export_request(kernel_context);
    request.plan.context_id = context_id.to_string();
    request.plan.provider_accounts = ManagedContextProviderAccountSelection::Selected {
        accounts: vec![ManagedContextProviderAccount {
            provider: "claude".to_string(),
            account_profile: profile_id.clone(),
        }],
    };
    request.provider_accounts = ManagedContextPackageProviderAccounts::Selected {
        materializations: Vec::new(),
        vault_logins,
        vault_seed: None,
    };
    request.package_path = transfer.fixture.root.join(format!("{context_id}.chariox"));
    let exported = export_managed_context_package(request).expect("export package");

    let error = transfer
        .apply(&exported)
        .expect_err("a development archive that does not open fails the import");
    let message = format!("{error:?}");
    assert!(
        message.contains("development") && !message.contains("schema version"),
        "the import must fail at the development step, after the login was written: {message}"
    );

    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "claude", &profile_id)
            .is_err(),
        "the login's profile is rolled back"
    );
    let target_vault = PathBuf::from(&transfer.target.config.user_config.credential_vault.path);
    assert!(!target_vault.exists(), "the transferred Vault is removed");
    assert_eq!(
        fs::read_dir(target_vault.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains("vault"))
            .map(|entry| entry.file_name())
            .collect::<Vec<_>>(),
        Vec::<std::ffi::OsString>::new(),
        "no Vault file or key envelope is left half-installed"
    );
    assert!(
        !transfer
            .fixture
            .root
            .join("target-home/.chariox/managed-context/kernel-context")
            .exists(),
        "the kernel context is rolled back"
    );
}

#[test]
fn a_rollback_on_a_locked_vault_keeps_the_profile_so_a_later_rollback_clears_the_login() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-locked-rollback");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let receipt = transfer
        .apply(&transfer.export("context-locked", &[&profile_id]))
        .expect("apply package");
    let vault = Path::new(&transfer.target.config.user_config.credential_vault.path);
    // The new machine's Vault lapsed (restart, unlock lease) before Cloud rejected the transfer.
    crate::secret::lock_chariox_encrypted_vault(vault).expect("lock the target Vault");

    let rollback = || {
        transfer.target.enter();
        rollback_managed_context_package_application(
            &receipt,
            &transfer.target.config.relay_private_key,
            Some(&transfer.target_accounts()),
            None,
            None,
        )
    };
    rollback().expect_err("a locked Vault cannot remove the login");
    crate::secret::unlock_chariox_encrypted_vault(
        vault,
        PASSPHRASE,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("reopen the target Vault");
    rollback().expect("the retried rollback succeeds");

    assert_eq!(
        transfer.target.vault_token(&profile_id),
        None,
        "the retried rollback removes the login from the rejected machine's Vault"
    );
    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "claude", &profile_id)
            .is_err(),
        "and the profile"
    );
}

// Row 582: a machine with no Vault of its own gets one from the key the source sealed for it.
#[test]
fn a_vault_seed_in_the_package_creates_the_receiving_vault_before_the_login_is_written() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("vault-seed-creates");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let seed = transfer.vault_seed_for(&transfer.target);
    let exported = transfer.export_with_kernel_and_seed(
        "context-seed-creates",
        &[&profile_id],
        ManagedContextPackageKernel::Empty,
        Some(Box::new(seed)),
    );
    let vault_path = PathBuf::from(&transfer.target.config.user_config.credential_vault.path);
    assert!(!vault_path.exists(), "the new machine starts with no Vault");

    let receipt = transfer
        .apply(&exported)
        .expect("the package creates the Vault and installs the login");
    let ManagedContextImportedProviderAccounts::Selected { accounts, .. } =
        &receipt.provider_accounts
    else {
        panic!("the selection stays recorded");
    };
    assert_eq!(accounts.len(), 1);
    assert!(
        vault_path.exists(),
        "the receiving kernel made its own Vault"
    );
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN),
        "the login is in the new Vault"
    );
    assert!(
        plain_files_containing(&transfer.fixture.root, FIRST_TOKEN).is_empty(),
        "no secret value sits in a plain file"
    );
}

#[test]
fn a_vault_seed_never_replaces_a_vault_the_receiver_already_has() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("vault-seed-existing");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let seed = transfer.vault_seed_for(&transfer.target);
    // The receiver made a Vault of its own and then closed it.
    transfer.target.enter();
    crate::secret::create_vault_from_key_seed(
        Path::new(&transfer.target.config.user_config.credential_vault.path),
        &transfer.vault_seed_for(&transfer.target),
        &transfer.fixture.binding.target_kernel_id,
        &transfer.target.config.relay_private_key,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("an existing Vault");
    crate::secret::lock_chariox_encrypted_vault(Path::new(
        &transfer.target.config.user_config.credential_vault.path,
    ))
    .expect("close it");
    let exported = transfer.export_with_kernel_and_seed(
        "context-seed-existing",
        &[&profile_id],
        ManagedContextPackageKernel::Empty,
        Some(Box::new(seed)),
    );
    let error = transfer
        .apply(&exported)
        .expect_err("a closed Vault of the receiver stays the owner's to open");
    assert_target_vault_locked(&error);
    assert!(transfer
        .target
        .registry
        .get(OWNER, "claude", &profile_id)
        .is_err());
}

#[test]
fn a_vault_seed_sealed_for_another_kernel_creates_nothing() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("vault-seed-wrong-target");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let stranger = Kernel::with_unopened_vault(&transfer.fixture.root, "stranger-kernel");
    let seed = transfer.vault_seed_for(&stranger);
    let exported = transfer.export_with_kernel_and_seed(
        "context-seed-wrong-target",
        &[&profile_id],
        ManagedContextPackageKernel::Empty,
        Some(Box::new(seed)),
    );
    let vault_path = PathBuf::from(&transfer.target.config.user_config.credential_vault.path);
    transfer
        .apply(&exported)
        .expect_err("a seed sealed for another kernel is refused");
    assert!(!vault_path.exists(), "no Vault was created from it");
    assert!(transfer
        .target
        .registry
        .get(OWNER, "claude", &profile_id)
        .is_err());
}

#[test]
fn a_vault_seed_finds_an_existing_vault_addressed_with_a_home_relative_path() {
    crate::test_support::isolated_env_test!();
    let mut transfer = Transfer::with_unopened_target("vault-seed-home-relative");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    // The receiver's configured Vault path is `~/...`, as the default is when CHARIOX_HOME is unset.
    let home = transfer.fixture.root.join("target-user-home");
    fs::create_dir_all(&home).expect("create the user home");
    std::env::set_var("HOME", &home);
    transfer.target.config.user_config.credential_vault.path = "~/vault.json".to_string();
    transfer.target.enter();
    crate::secret::create_vault_from_key_seed(
        home.join("vault.json"),
        &transfer.vault_seed_for(&transfer.target),
        &transfer.fixture.binding.target_kernel_id,
        &transfer.target.config.relay_private_key,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("the receiver's own open Vault");
    let seed = transfer.vault_seed_for(&transfer.target);
    let exported = transfer.export_with_kernel_and_seed(
        "context-seed-home-relative",
        &[&profile_id],
        ManagedContextPackageKernel::Empty,
        Some(Box::new(seed)),
    );
    transfer
        .apply(&exported)
        .expect("an open Vault that exists is used, not created again");
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN)
    );
}

#[test]
fn a_failed_import_rolls_back_a_seed_created_vault_so_retry_succeeds() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("vault-seed-rollback-retry");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let target_vault = PathBuf::from(&transfer.target.config.user_config.credential_vault.path);
    assert!(!target_vault.exists(), "target starts with no Vault");

    // 1. Export a package with a Vault seed AND a broken development archive so import fails after the seed creates target_vault.
    let failing_context_id = "context-seed-rollback";
    transfer.source.enter();
    let vault_logins = vec![transfer
        .source
        .registry
        .export_vault_login(
            &transfer.source.config,
            OWNER,
            "claude",
            &profile_id,
            &transfer.seal(failing_context_id),
        )
        .expect("export Vault login")];
    let seed = transfer.vault_seed_for(&transfer.target);
    let mut failing_request = transfer
        .fixture
        .export_request(ManagedContextPackageKernel::Empty);
    failing_request.plan.context_id = failing_context_id.to_string();
    failing_request.plan.provider_accounts = ManagedContextProviderAccountSelection::Selected {
        accounts: vec![ManagedContextProviderAccount {
            provider: "claude".to_string(),
            account_profile: profile_id.clone(),
        }],
    };
    failing_request.provider_accounts = ManagedContextPackageProviderAccounts::Selected {
        materializations: Vec::new(),
        vault_logins,
        vault_seed: Some(Box::new(seed)),
    };
    failing_request.package_path = transfer
        .fixture
        .root
        .join(format!("{failing_context_id}.chariox"));
    let failing_exported =
        export_managed_context_package(failing_request).expect("export failing package");

    transfer
        .apply(&failing_exported)
        .expect_err("broken development archive fails after seed-created Vault");
    assert!(
        !target_vault.exists(),
        "rollback removes the seed-created target Vault file so a restart never sees a partial locked Vault"
    );
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&target_vault)
            .expect("vault status")
            .unlocked,
        "rollback also clears the in-memory unlock for the removed Vault"
    );
    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "claude", &profile_id)
            .is_err(),
        "imported profile was rolled back"
    );

    // 2. Retrying with a valid package starting from the rolled-back state succeeds cleanly without asking to unlock a stale Vault.
    let retry_seed = transfer.vault_seed_for(&transfer.target);
    let valid_exported = transfer.export_with_kernel_and_seed(
        "context-seed-retry-ok",
        &[&profile_id],
        ManagedContextPackageKernel::Empty,
        Some(Box::new(retry_seed)),
    );
    transfer
        .apply(&valid_exported)
        .expect("retry after rollback creates target Vault and installs login");
    assert!(target_vault.exists());
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN)
    );
}

#[test]
fn seed_vault_import_keeps_manifest_digest_stable_and_recovers_after_lost_cloud_completion_and_target_restart(
) {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("vault-seed-replay-restart");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let target_vault = PathBuf::from(&transfer.target.config.user_config.credential_vault.path);
    assert!(!target_vault.exists());

    let context_id = "context-seed-replay";
    let seed = transfer.vault_seed_for(&transfer.target);
    let exported = transfer.export_with_kernel_and_seed(
        context_id,
        &[&profile_id],
        ManagedContextPackageKernel::Empty,
        Some(Box::new(seed)),
    );

    // 1. First apply creates the target Vault from seed and leaves the ownership marker intact
    // until Cloud completion + local commit finish.
    let receipt_1 = transfer.apply(&exported).expect("first seed apply");
    let receipt_1_json = serde_json::to_string(&receipt_1).expect("serialize receipt 1");
    let digest_1 =
        crate::managed_context::cloud_completion::context_manifest_digest(&receipt_1_json).unwrap();
    assert!(target_vault.exists());

    // 2. Simulate lost Cloud completion response + target restart (Vault is now closed on disk).
    crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
    crate::secret::clear_vault_secret_process_cache().unwrap();
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&target_vault)
            .unwrap()
            .unlocked
    );

    // 3. Resumed apply after target restart reopens its own seed Vault (without stalling on an
    // unlock) and produces the exact same receipt JSON & Cloud manifest digest.
    let receipt_2 = transfer
        .apply(&exported)
        .expect("resumed apply after restart must succeed without unlock stall");
    let receipt_2_json = serde_json::to_string(&receipt_2).expect("serialize receipt 2");
    let digest_2 =
        crate::managed_context::cloud_completion::context_manifest_digest(&receipt_2_json).unwrap();
    assert_eq!(receipt_1_json, receipt_2_json);
    assert_eq!(digest_1, digest_2);
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN)
    );

    // 4. Recovered rollback across a restart (before commit clears the marker) still removes the
    // seed-created target Vault cleanly.
    crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
    rollback_persisted_managed_context_publication(
        ManagedContextPackageImportRequest {
            package_path: exported.package_path.clone(),
            expected_package_sha256: exported.package_sha256.clone(),
            expected_binding: ManagedContextPackageBinding {
                plan: exported.plan.clone(),
                ..transfer.fixture.binding.clone()
            },
        },
        &transfer.fixture.root.join("unused-development"),
        &transfer.target.config.relay_private_key,
        Some(&transfer.target_accounts()),
        None,
    )
    .expect("recovered rollback removes uncommitted seed-created Vault");
    assert!(!target_vault.exists());

    // 5. After commit clears the ownership marker, a subsequent rollback cannot delete the
    // committed Vault.
    transfer.apply(&exported).expect("apply before commit");
    crate::managed_context::target_vault::finish_seed_created_target_vault(
        &transfer.target.config,
        context_id,
    );
    crate::managed_context::target_vault::rollback_seed_created_target_vault_for_context(
        &transfer.target.config,
        context_id,
    )
    .expect("rollback after commit is a no-op");
    assert!(target_vault.exists());
}

#[test]
fn independent_vault_write_without_rekey_preserves_vault_during_managed_context_rollback() {
    crate::test_support::isolated_env_test!();
    use crate::secret::CredentialVaultStore;

    let transfer = Transfer::with_unopened_target("independent-vault-write-rollback");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let target_vault = PathBuf::from(&transfer.target.config.user_config.credential_vault.path);
    assert!(!target_vault.exists());

    let context_id = "context-independent-write";
    let seed = transfer.vault_seed_for(&transfer.target);
    let exported = transfer.export_with_kernel_and_seed(
        context_id,
        &[&profile_id],
        ManagedContextPackageKernel::Empty,
        Some(Box::new(seed)),
    );

    // 1. Seed import creates the target Vault and installs the imported provider login.
    let receipt = transfer.apply(&exported).expect("seed apply succeeds");
    assert!(target_vault.exists());
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN)
    );

    // 2. Before Cloud completion, the owner saves an unrelated credential directly into the open
    // seed-created Vault WITHOUT rekeying.
    let target_store =
        crate::secret::CharioxEncryptedCredentialVaultStore::new(target_vault.clone());
    target_store
        .set_secret("owner_svc", "independent_token", "keep-owner-secret")
        .expect("owner saves unrelated credential in open Vault");

    // 3. Cloud rejects completion and triggers terminal managed-context rollback. Rollback must
    // preserve the Vault file and the owner's unrelated credential while removing only the
    // imported provider login.
    transfer.target.enter();
    rollback_managed_context_package_application(
        &receipt,
        &transfer.target.config.relay_private_key,
        Some(&transfer.target_accounts()),
        None,
        None,
    )
    .expect("managed-context package rollback succeeds");
    crate::managed_context::target_vault::rollback_seed_created_target_vault_for_context(
        &transfer.target.config,
        context_id,
    )
    .expect("seed Vault rollback preserves Vault with independent owner write");

    assert!(
        target_vault.exists(),
        "Vault with independent owner write must never be unlinked on terminal rollback"
    );
    assert!(
        transfer.target.vault_token(&profile_id).is_none(),
        "imported provider login was still rolled back"
    );
    assert_eq!(
        target_store
            .get_secret("owner_svc", "independent_token")
            .expect("independent owner credential remains readable"),
        "keep-owner-secret"
    );
    assert!(
        !crate::managed_context::target_vault::seed_vault_owned_by_context(
            &transfer.target.config,
            context_id
        ),
        "seed ownership ended when the owner wrote an independent credential"
    );
}

#[test]
fn separate_import_commit_preserves_vault_when_seed_creator_rolls_back() {
    crate::test_support::isolated_env_test!();

    let transfer = Transfer::with_unopened_target("separate-import-rollback");
    let profile_a = transfer
        .source
        .vault_login_profile("Import A token", FIRST_TOKEN);
    let profile_b = transfer
        .source
        .vault_login_profile("Import B token", SECOND_TOKEN);
    let target_vault = PathBuf::from(&transfer.target.config.user_config.credential_vault.path);
    assert!(!target_vault.exists());

    // 1. Import A creates the target Vault from seed and installs profile A, then waits for Cloud completion.
    let context_a = "context-seed-creator-a";
    let seed = transfer.vault_seed_for(&transfer.target);
    let exported_a = transfer.export_with_kernel_and_seed(
        context_a,
        &[&profile_a],
        ManagedContextPackageKernel::Empty,
        Some(Box::new(seed)),
    );
    let receipt_a = transfer.apply(&exported_a).expect("import A seed apply");
    assert!(target_vault.exists());
    assert!(
        crate::managed_context::target_vault::seed_vault_owned_by_context(
            &transfer.target.config,
            context_a
        ),
        "import A owns the seed-created Vault before any other writer touches it"
    );

    // 2. While Import A awaits Cloud completion, separate Import B (no seed, distinct context_id)
    // installs and commits profile B into the now-open target Vault.
    let context_b = "context-separate-import-b";
    let exported_b = transfer.export_with_kernel_and_seed(
        context_b,
        &[&profile_b],
        ManagedContextPackageKernel::Empty,
        None,
    );
    transfer
        .apply(&exported_b)
        .expect("import B installs into open Vault");
    assert_eq!(
        transfer.target.vault_token(&profile_b).as_deref(),
        Some(SECOND_TOKEN)
    );
    assert!(
        !crate::managed_context::target_vault::seed_vault_deletable_on_rollback(
            &transfer.target.config,
            context_a
        ),
        "import B's write under a different context_id revokes import A's whole-file Vault deletion permission"
    );
    assert!(
        crate::managed_context::target_vault::seed_vault_owned_by_context(
            &transfer.target.config,
            context_a
        ),
        "import A retains seed-bound reopen permission across a restart until completion or rekey"
    );

    // 3. Target restarts while Import A still awaits Cloud completion: Import A's retry must
    // reopen its seed-created Vault cleanly (not fail with target_vault_locked) while preserving B.
    crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
    crate::secret::clear_vault_secret_process_cache().unwrap();
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&target_vault)
            .unwrap()
            .unlocked
    );
    let receipt_a_retry = transfer
        .apply(&exported_a)
        .expect("import A retry after B write and target restart must reopen its own seed Vault");
    assert_eq!(
        serde_json::to_string(&receipt_a).unwrap(),
        serde_json::to_string(&receipt_a_retry).unwrap(),
        "reopened retry preserves exact receipt and Cloud manifest digest"
    );
    assert_eq!(
        transfer.target.vault_token(&profile_b).as_deref(),
        Some(SECOND_TOKEN),
        "import A retry preserves import B's committed login"
    );

    // 4. Cloud rejects Import A's completion and triggers terminal rollback for Import A.
    // Rollback must remove Import A's profile while preserving the Vault and Import B's committed profile.
    transfer.target.enter();
    rollback_managed_context_package_application(
        &receipt_a_retry,
        &transfer.target.config.relay_private_key,
        Some(&transfer.target_accounts()),
        None,
        None,
    )
    .expect("import A package rollback succeeds");
    crate::managed_context::target_vault::rollback_seed_created_target_vault_for_context(
        &transfer.target.config,
        context_a,
    )
    .expect("import A seed Vault rollback preserves Vault shared with committed import B");

    assert!(
        target_vault.exists(),
        "Vault holding Import B's committed login must never be unlinked by Import A's rollback"
    );
    assert!(
        transfer.target.vault_token(&profile_a).is_none(),
        "Import A's login was rolled back"
    );
    assert_eq!(
        transfer.target.vault_token(&profile_b).as_deref(),
        Some(SECOND_TOKEN),
        "Import B's committed login remains intact and readable"
    );
    assert!(
        !crate::managed_context::target_vault::seed_vault_owned_by_context(
            &transfer.target.config,
            context_a
        ),
        "terminal rollback cleans Import A's marker"
    );
}

/// The official check of this test machine cannot tell whether the login works: the provider
/// answers the turn with an overload error, as it may for any carried login.
fn make_provider_check_inconclusive() -> String {
    let executable = PathBuf::from(std::env::var_os("CHARIOX_CLAUDE_BIN").expect("test claude"));
    let working = fs::read_to_string(&executable).expect("read the test claude executable");
    fs::write(
        &executable,
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.2.0; exit 0; fi
if [ "$1" = -p ]; then
  printf '%s\n' '{"type":"result","subtype":"success","is_error":true,"num_turns":1,"api_error_status":529,"usage":{"output_tokens":0},"result":"API Error: 529 Overloaded"}'
  exit 1
fi
while IFS= read -r line; do :; done
"#,
    )
    .expect("rewrite the test claude executable");
    working
}

/// L21: a carried login whose check is inconclusive makes the import roll back the file logins
/// it already installed. When that rollback takes a profile away but cannot delete its files
/// (another process still writing there), the next attempt of the same transfer must finish
/// that rollback, not publish beside it: otherwise every later rollback finds both copies and
/// each retry answers `managed_context_unavailable` for good.
#[test]
fn a_retry_after_a_rollback_that_left_files_behind_imports_the_same_package() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::with_unopened_target("retry-after-unfinished-rollback");
    let _homes = FixtureProviderHomes::new(&transfer.fixture.root.join("target-home"));
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let source_files = ProviderAccountProfileRegistry::open(
        transfer.fixture.root.join("source-files/accounts.json"),
    )
    .expect("open source file-login registry");
    let codex = source_files
        .create_managed(OWNER, "codex", "Codex")
        .expect("create source Codex account");
    let codex_home = source_files
        .resolve_environment(OWNER, "codex", &codex.profile_id)
        .expect("resolve source Codex account")["CODEX_HOME"]
        .clone();
    fs::write(
        Path::new(&codex_home).join("auth.json"),
        r#"{"token":"codex-file-login"}"#,
    )
    .expect("write source Codex login");
    let codex_login = source_files
        .export_managed_context_materialization(OWNER, "codex", &codex.profile_id)
        .expect("export source Codex login");

    let context_id = "context-retry-after-rollback";
    transfer.source.enter();
    let vault_logins = vec![transfer
        .source
        .registry
        .export_vault_login(
            &transfer.source.config,
            OWNER,
            "claude",
            &profile_id,
            &transfer.seal(context_id),
        )
        .expect("export Vault login")];
    let seed = transfer.vault_seed_for(&transfer.target);
    let mut request = transfer
        .fixture
        .export_request(ManagedContextPackageKernel::Empty);
    request.plan.context_id = context_id.to_string();
    request.plan.development = ManagedContextDevelopmentSelection::Empty;
    request.development = ManagedContextPackageDevelopment::Empty;
    request.plan.provider_accounts = ManagedContextProviderAccountSelection::Selected {
        accounts: vec![
            ManagedContextProviderAccount {
                provider: "claude".into(),
                account_profile: profile_id.clone(),
            },
            ManagedContextProviderAccount {
                provider: "codex".into(),
                account_profile: codex.profile_id.clone(),
            },
        ],
    };
    request.provider_accounts = ManagedContextPackageProviderAccounts::Selected {
        materializations: vec![codex_login],
        vault_logins,
        vault_seed: Some(Box::new(seed)),
    };
    request.package_path = transfer.fixture.root.join(format!("{context_id}.chariox"));
    let exported = export_managed_context_package(request).expect("export package");
    let codex_parent = transfer
        .target
        .home
        .join("provider-accounts")
        .join(OWNER)
        .join("codex");
    let leftovers = || {
        fs::read_dir(&codex_parent)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.contains(".managed-context-"))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    let working_check = make_provider_check_inconclusive();
    crate::account_profile::fail_next_managed_context_rollback_cleanup();
    let first = transfer
        .apply(&exported)
        .expect_err("an inconclusive check stops the import");
    assert!(
        matches!(
            first,
            DaemonError::ManagedContext {
                code: "managed_context_unavailable",
                retryable: true,
                ..
            }
        ),
        "the unfinished rollback is reported as retryable: {first:?}"
    );
    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "codex", &codex.profile_id)
            .is_err(),
        "the rollback took the Codex profile away"
    );
    assert_eq!(
        leftovers().len(),
        1,
        "its files stayed under the rollback name"
    );

    let retried = transfer
        .apply(&exported)
        .expect_err("the check is still inconclusive");
    assert!(
        matches!(
            retried,
            DaemonError::ManagedContext {
                code: "provider_account_login_check_unavailable",
                operation: "verify provider account login",
                retryable: true,
                ..
            }
        ),
        "the retry fails for the check's own reason, its rollback completes: {retried:?}"
    );
    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "codex", &codex.profile_id)
            .is_err(),
        "no Codex replica stays behind a failed import"
    );
    assert!(
        leftovers().is_empty(),
        "nothing stays on disk: {:?}",
        leftovers()
    );

    fs::write(
        std::env::var_os("CHARIOX_CLAUDE_BIN").expect("test claude"),
        working_check,
    )
    .expect("restore the working check");
    transfer
        .apply(&exported)
        .expect("the same transfer imports once the check passes");
    transfer
        .target
        .registry
        .get(OWNER, "codex", &codex.profile_id)
        .expect("the Codex login is installed");
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN)
    );
    assert!(
        leftovers().is_empty(),
        "nothing stays on disk: {:?}",
        leftovers()
    );
}

#[test]
fn provider_check_distinguishes_rejected_login_from_inconclusive_check() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("provider-check-rejected-vs-inconclusive");
    let profile_id = transfer
        .source
        .vault_login_profile("Vault token", FIRST_TOKEN);
    let exported = transfer.export("context-provider-check-classification", &[&profile_id]);

    let executable = PathBuf::from(std::env::var_os("CHARIOX_CLAUDE_BIN").expect("test claude"));
    let working_check = fs::read_to_string(&executable).expect("read the test claude executable");
    let write_check_response = |response: &str, exit_code: u8| {
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = --version ]; then echo 2.2.0; exit 0; fi\n\
             if [ \"$1\" = -p ]; then\n\
               printf '%s\\n' '{response}'\n\
               exit {exit_code}\n\
             fi\n\
             while IFS= read -r line; do :; done\n"
        );
        fs::write(&executable, script).expect("rewrite the test claude executable");
    };

    // 1. HTTP 401 rejected login must be a non-retryable terminal refusal, not transport_error.
    write_check_response(
        r#"{"type":"result","subtype":"success","is_error":true,"num_turns":1,"api_error_status":401,"usage":{"output_tokens":0},"result":"API Error: 401 Invalid authentication credentials"}"#,
        1,
    );
    let rejected = transfer
        .apply(&exported)
        .expect_err("a rejected login must fail the import");
    assert!(
        matches!(
            rejected,
            DaemonError::ManagedContext {
                code: "provider_account_login_rejected",
                operation: "verify provider account login",
                retryable: false,
                ..
            }
        ),
        "HTTP 401 rejected login must return non-retryable provider_account_login_rejected, got {rejected:?}"
    );
    assert!(
        transfer
            .target
            .registry
            .get(OWNER, "claude", &profile_id)
            .is_err(),
        "rejected login leaves no registered profile"
    );
    assert!(
        transfer.target.vault_token(&profile_id).is_none(),
        "rejected login writes no Vault credential"
    );

    // 2. HTTP 529 inconclusive check must remain retryable with its own distinct code.
    write_check_response(
        r#"{"type":"result","subtype":"success","is_error":true,"num_turns":1,"api_error_status":529,"usage":{"output_tokens":0},"result":"API Error: 529 Overloaded"}"#,
        1,
    );
    let inconclusive = transfer
        .apply(&exported)
        .expect_err("an inconclusive check must fail the import");
    assert!(
        matches!(
            inconclusive,
            DaemonError::ManagedContext {
                code: "provider_account_login_check_unavailable",
                operation: "verify provider account login",
                retryable: true,
                ..
            }
        ),
        "HTTP 529 inconclusive check must return retryable provider_account_login_check_unavailable, got {inconclusive:?}"
    );

    // 3. Once the provider check recovers, retrying the same package succeeds.
    fs::write(&executable, working_check).expect("restore working test claude");
    transfer
        .apply(&exported)
        .expect("retrying after an inconclusive check succeeds once verified");
    assert_eq!(
        transfer.target.vault_token(&profile_id).as_deref(),
        Some(FIRST_TOKEN)
    );
}

#[test]
fn vault_login_transfer_preserves_setup_token_issued_at_timestamp() {
    crate::test_support::isolated_env_test!();
    let transfer = Transfer::new("vault-login-preserves-issued-at");
    transfer.source.enter();
    let profile = transfer
        .source
        .registry
        .create_managed(OWNER, "claude", "Work")
        .expect("create profile");
    crate::test_support::authenticate_provider_account(
        &transfer.source.registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .expect("authenticate profile");
    let original_issued_at = 1_700_000_000_000u64;
    crate::provider::store_provider_account_credential_with_issued_at(
        &transfer.source.config,
        OWNER,
        "claude",
        &profile.profile_id,
        FIRST_TOKEN,
        false,
        Some(original_issued_at),
    )
    .expect("store Vault credential with original timestamp");

    let exported = transfer.export("ctx-issued-at", &[&profile.profile_id]);
    transfer
        .apply(&exported)
        .expect("target should install transferred Vault login");
    transfer.target.enter();
    assert_eq!(
        crate::provider::provider_account_credential_issued_at_ms(
            OWNER,
            "claude",
            &profile.profile_id,
        )
        .unwrap(),
        Some(original_issued_at),
        "rented machine must keep the setup token's original issuance date so the 1-year warning stays accurate"
    );
}
